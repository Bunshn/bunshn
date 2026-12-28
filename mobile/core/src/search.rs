//! The search over the messages of every thread on every paired computer (`Request::Search`). Each
//! computer answers when it can, and what it found is put with what the others did.

use std::cmp::Reverse;
use std::path::Path;

use bunshn_client::find::{self, Term};
use bunshn_client::reports::age;
use bunshn_protocol::{
    Project, Request, Response, Role, SearchResults, Snippet, Thread, ThreadHits, ThreadId,
    ThreadPart,
};

use crate::ask::{all_of, cannot};
use crate::{Core, Inner, draw_new_diagrams, id_of, kept, lock, now_ms};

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

impl Inner {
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
                let away = link.and_then(|l| cannot(&name, &l, "search", "searched"));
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
    async fn search_one(&self, no: u64, computer: String, query: &str) {
        let req = Request::Search {
            query: query.to_owned(),
        };
        let found = match self.ask_one(&computer, &req).await {
            Ok(Response::Search(found)) => Ok(found),
            Ok(_) => Err("did not answer".to_owned()),
            Err(why) => Err(why.unwrap_or_else(|e| format!("could not search ({e})"))),
        };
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
        all_of(
            all.iter()
                .map(|(id, _)| self.search_one(no, id.clone(), &query)),
        )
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
