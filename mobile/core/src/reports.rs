//! The cards of sub-threads in the chat above them: what one says that has reported, what is under
//! it once it is opened, and the document it showed. How a report reads and whether it stands for
//! its sub-thread is one rule in all Bunshn apps (`bunshn_client::reports`, `questions`).

use std::collections::HashMap;

use bunshn_client::asks::{ASKED_AFTER, asked_at, waits};
use bunshn_client::goals;
use bunshn_client::questions::page;
use bunshn_client::reports::{Stands, age, body, outcome, stands};
use bunshn_client::words::{BEING_WRITTEN, NOT_CONFIRMED, visible};
use bunshn_client::workers::{self as shared, State as Goes};
use bunshn_protocol::{
    Approval, ApprovalId, ChildReport, Document, HalfAnswer, MessageTo, PASSED_ON, Request,
    Response, ShownPlace, Thread, ThreadId, ThreadStatus, Unsent, answers_in, not_ours,
};

use crate::chat::{Ask, Item, Question, Shown};
use crate::log::{Log, Row};
use crate::model::{self, State};
use crate::places::{Lead, Spot};
use crate::work::WorkerState;
use crate::{Core, CoreError, FileView, Inner, failed, lock, now_ms};

/// The most characters of an outcome: the card has room for three lines.
const LINE: usize = 300;
const GONE: &str = "No longer there";

/// What a sub-thread reported, folded. A tap opens it (`Core::fold`): `WholeReport` comes under it.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct ReportCard {
    pub title: String,
    /// "Sub-thread · Codex".
    pub about: String,
    pub line: String,
    /// The question its reply ends on, "" if none: only text, to be shown whole.
    pub question: String,
    pub state: WorkerState,
    /// When it came, for `ago`. `None`: not known.
    pub at: Option<i64>,
    /// The user has not read it yet.
    pub unread: bool,
    pub doc: Option<Doc>,
    /// The sub-thread, if it is still there.
    pub thread_id: Option<String>,
    pub open: bool,
}

/// All of a report.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct WholeReport {
    /// Markdown, "" when there is no reply.
    pub text: String,
    pub images: Vec<String>,
    pub files: Vec<String>,
    /// What else its sub-thread showed, as far as that is here.
    pub docs: Vec<Doc>,
    pub answers: Vec<Given>,
    /// How long it worked, "" if not known.
    pub worked: String,
    pub thread_id: Option<String>,
}

/// What came of a question of the sub-thread.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Given {
    pub question: String,
    /// "": the user did not answer.
    pub answer: String,
    /// That the main agent passed it on, and the user did not confirm it, else "".
    pub note: String,
}

/// A document that a sub-thread showed.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Doc {
    pub name: String,
    /// "File in Web shop".
    pub line: String,
    /// Of a file: for `Core::document`.
    pub spot: Spot,
    /// Whose it is, also if that thread is gone.
    pub thread_id: String,
    /// It is being written now.
    pub written: bool,
}

/// Which question of a request shows, and what can be done with it.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct QuestionPage {
    pub at: u32,
    /// "1 of 2", "" when there is only one.
    pub label: String,
    pub back: bool,
    pub next: bool,
    pub submit: bool,
}

/// The newest report of each sub-thread in a chat: its row, and the turn that it began.
pub type Newest = HashMap<ThreadId, (usize, usize)>;

/// The key of the report that began the `n`-th turn, on the screen and in `Log::folds`.
pub fn report_key(n: usize) -> String {
    format!("report {n}")
}

pub fn newest(log: &Log) -> Newest {
    let mut out = Newest::new();
    let mut n = log.users_before;
    for (i, row) in log.rows.iter().enumerate() {
        let Row::User(text) = row else { continue };
        n += 1;
        if let Some(r) = ChildReport::parse(text) {
            out.insert(ThreadId(r.id.to_owned()), (i, n));
        }
    }
    out
}

fn questions(log: &Log) -> Option<&Approval> {
    log.asks.first().filter(|a| !a.questions.is_empty())
}

impl State {
    /// The questions that wait in a sub-thread, if its chat is here.
    fn questions_of(&self, t: &Thread) -> Option<&Approval> {
        let log = self.logs.get(&t.id)?;
        questions(log).filter(|_| waits(t))
    }

    /// When a sub-thread asked the questions that wait.
    pub fn asked_when(&self, t: &Thread) -> Option<i64> {
        asked_at(&self.questions_of(t)?.approval_id)
    }

    /// Whether its newest report stands in `log`, the chat above it, and not its row.
    pub fn reported(&self, id: &ThreadId, log: &Log, newest: &Newest) -> bool {
        let Some((row, n)) = newest.get(id).copied() else {
            return false;
        };
        let Some(t) = self.thread(id) else {
            return true;
        };
        let turns = self.logs.get(id).and_then(|log| log.turns.last());
        let began = turns.map(|t| t.started_at).filter(|at| *at > 0);
        let at = log.said_when(row, n).or_else(|| {
            // Just heard: its row moves behind it with its next turn.
            let kid = |r: &Row| matches!(r, Row::Kid(kid) if kid == id);
            let its = log.rows.iter().position(kid);
            its.is_none_or(|its| its < row).then_some(i64::MAX)
        });
        stands(t.status, began, self.asked_when(t), at) == Stands::Report
    }

    /// The card of the report that began the `n`-th turn with row `i` of `log`, and what is under
    /// it.
    pub fn report(
        &self,
        r: &ChildReport,
        (i, n): (usize, usize),
        log: &Log,
        newest: &Newest,
    ) -> Vec<Shown> {
        let key = report_key(n);
        let id = ThreadId(r.id.to_owned());
        let its = self.thread(&id);
        let up = its.and_then(|t| self.thread(t.parent_id.as_ref()?));
        let worker = its.zip(up).map(|(t, up)| self.sub_thread(t, up, 0));
        let latest = newest.get(&id).is_some_and(|at| at.0 == i) && self.reported(&id, log, newest);
        let said = outcome(r);
        let (mut state, mut line) = (said.state, said.line);
        // The report says only that it did not finish.
        if let Some(w) = worker.as_ref().filter(|_| latest && !r.ok)
            && w.state == Goes::Failed
        {
            (state, line) = (w.state, w.line.clone());
        }
        let folds = self.log().map(|log| &log.folds);
        let open = folds.and_then(|f| f.get(&key)).copied().unwrap_or(false);
        let at = log.said_when(i, n);
        let thread_id = its.map(|t| t.id.0.clone());
        let doc = r.document.and_then(|d| self.doc(&id, d));
        let mut out = vec![Shown::plain(
            key.clone(),
            Item::Report {
                card: ReportCard {
                    title: visible(&r.title.split_whitespace().collect::<Vec<_>>().join(" ")),
                    about: worker
                        .as_ref()
                        .map_or(shared::Kind::SubThread.word().to_owned(), |w| w.about()),
                    line: visible(&line).chars().take(LINE).collect(),
                    question: visible(&said.question.unwrap_or_default()),
                    state: state.into(),
                    at,
                    unread: latest && its.is_some_and(|t| t.unread_at.is_some()),
                    doc: doc.clone(),
                    thread_id: thread_id.clone(),
                    open,
                },
            },
        )];
        if open {
            let reply = model::blocks(body(r.reply.unwrap_or_default()));
            let refs = model::refs(&reply.join("\n\n"));
            let mut docs = match latest {
                true => self.docs(&id),
                false => Vec::new(),
            };
            docs.retain(|d| doc.as_ref().is_none_or(|doc| doc.spot != d.spot));
            let given = r.answers.and_then(answers_in).unwrap_or_default();
            let given = given.into_iter().map(|(question, answer)| {
                let answer = answer.unwrap_or_default();
                let passed = answer.strip_prefix(PASSED_ON);
                Given {
                    question: question.to_owned(),
                    answer: passed.unwrap_or(answer).to_owned(),
                    note: passed.map_or("", |_| NOT_CONFIRMED).to_owned(),
                }
            });
            let body = WholeReport {
                text: refs.text,
                images: refs.images,
                files: refs.files,
                docs,
                answers: given.collect(),
                worked: self.worked(&id, at),
                thread_id,
            };
            out.push(Shown::plain(
                format!("{key} body"),
                Item::ReportBody { body },
            ));
        }
        out
    }

    /// How long a sub-thread worked for what it reported at `at`.
    fn worked(&self, id: &ThreadId, at: Option<i64>) -> String {
        let turns = self.logs.get(id).map_or(&[][..], |log| &log.turns);
        let over = turns.iter().rev().filter_map(|t| {
            let end = t.finished_at.filter(|_| t.started_at > 0)?;
            at.is_none_or(|at| end <= at).then(|| end - t.started_at)
        });
        over.take(1).map(|ms| goals::time(ms.max(0))).collect()
    }

    /// A document of the sub-thread `id`.
    fn doc(&self, id: &ThreadId, d: Document) -> Option<Doc> {
        let thread_id = id.0.clone();
        let written = match d {
            Document::Page(page) => ShownPlace::Page(page),
            Document::File(path) => ShownPlace::File {
                path: path.to_owned(),
                line: None,
            },
        };
        let written = self.being_written(id, &written);
        let doc = |name: String, line, spot| {
            Some(Doc {
                name: visible(&name),
                line: match written {
                    true => BEING_WRITTEN.to_owned(),
                    false => line,
                },
                spot,
                thread_id: thread_id.clone(),
                written,
            })
        };
        let open = self.open_thread()?;
        match d {
            Document::Page(page) => {
                let spot = Spot::Page { id: page };
                match self.pads.about(&self.top(&open.id), page) {
                    Ok((title, ..)) => doc(title, "Scratchpad".to_owned(), spot),
                    Err(gone) => {
                        let line = if gone { GONE } else { "Scratchpad" };
                        doc(format!("Page {page}"), line.to_owned(), spot)
                    }
                }
            }
            Document::File(path) => {
                let root = self.place(id).root();
                let whole = path.starts_with(['/', '\\']) || path.contains(':');
                // With its folder: a picture is looked for from the open chat's.
                let path = match whole || root.is_empty() || root == self.place(&open.id).root() {
                    true => path.to_owned(),
                    false => format!("{}/{path}", root.trim_end_matches(['/', '\\'])),
                };
                let of = self.thread(id).unwrap_or(open);
                let project = self.projects.iter().find(|p| p.id == of.project_id);
                let line = match project {
                    _ if self.gone.contains(&(id.clone(), path.clone())) => GONE.to_owned(),
                    Some(p) => format!("File in {}", p.name),
                    None => "File".to_owned(),
                };
                let name = path.rsplit(['/', '\\']).next().unwrap_or(&path).to_owned();
                doc(name, line, Spot::File { path, line: None })
            }
        }
    }

    /// What a sub-thread showed in its latest turn, the last first, as far as its chat is here.
    pub fn docs(&self, id: &ThreadId) -> Vec<Doc> {
        let Some(log) = self.logs.get(id) else {
            return Vec::new();
        };
        let steps = log.rows[log.latest()..].iter().rev();
        let steps = steps.filter_map(|r| crate::log::step(r)?.lead.as_deref());
        let mut out: Vec<Doc> = Vec::new();
        for lead in steps {
            let doc = match lead {
                Lead::Shown(ShownPlace::File { path, .. }) => self.doc(id, Document::File(path)),
                Lead::Shown(ShownPlace::Page(page)) => self.doc(id, Document::Page(*page)),
                _ => None,
            };
            out.extend(doc.filter(|d| !out.contains(d)));
        }
        out
    }

    /// What a sub-thread said as it asked its questions, "" if they came in the middle of a turn.
    pub fn said_with_questions(&self, t: &Thread) -> String {
        let asked = self.questions_of(t).filter(|a| a.tool_name == ASKED_AFTER);
        let log = self.logs.get(&t.id).filter(|_| asked.is_some());
        let reply = log.map_or("", |log| log.reply()).trim();
        if reply.is_empty() {
            return String::new();
        }
        let line = outcome(&ChildReport {
            ok: true,
            // No report yet, so nobody has marked what reads like a word of Bunshn.
            reply: Some(&not_ours(reply)),
            ..Default::default()
        });
        line.line.chars().take(LINE).collect()
    }

    /// A card of the open chat names a page of the scratchpad.
    pub fn reports_page(&self, log: &Log) -> bool {
        let page = |r: &Row| {
            let Row::User(text) = r else { return false };
            let report = ChildReport::parse(text);
            matches!(report.and_then(|r| r.document), Some(Document::Page(_)))
        };
        let asks = |r: &Row| {
            let Row::Kid(id) = r else { return false };
            let busy = (self.thread(id)).is_some_and(|t| t.status != ThreadStatus::Idle);
            busy && (self.docs(id).iter()).any(|d| matches!(d.spot, Spot::Page { .. }))
        };
        log.rows.iter().any(|r| page(r) || asks(r))
    }
}

impl Inner {
    /// The user has read what this sub-thread said last.
    fn saw(&mut self, id: &ThreadId) {
        let on = self.online();
        let its = self.state.threads.iter_mut().find(|t| t.id == *id);
        // Asked once; the computer's word follows.
        if let Some(t) = its.filter(|_| on)
            && t.unread_at.take().is_some()
        {
            let thread_id = id.clone();
            self.request(Request::MarkRead { thread_id }, crate::Pending::Other);
        }
    }

    /// The card with this key is opened: if it is of the newest report of a sub-thread, that is
    /// read, and what else its turn showed is got.
    pub fn opened_report(&mut self, key: &str) {
        let Some(log) = self.state.shown_log() else {
            return;
        };
        let newest = newest(log);
        let its = newest.iter().find(|(_, (_, n))| report_key(*n) == key);
        // What it said since is not in this one.
        let its = its.filter(|(id, _)| self.state.reported(id, log, &newest));
        let Some(id) = its.map(|(id, _)| id.clone()) else {
            return;
        };
        self.saw(&id);
        if self.state.whole.insert(id) {
            self.load(false);
        }
    }
}

/// How long ago that was: "12m".
#[uniffi::export]
pub fn ago(at: i64) -> String {
    age(at, now_ms())
}

/// How long nothing of a request can be tapped once its card has come up, in milliseconds: the tap
/// may be meant for what was there before.
#[uniffi::export]
pub fn quiet_ms() -> u32 {
    bunshn_client::asks::QUIET.as_millis() as u32
}

/// What is filled in for one question.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Filled {
    pub picked: Vec<String>,
    pub typed: String,
}

/// The user taps the option `label` of a question with this filled in. Where only one counts, words
/// that are typed count and not the pick, so a pick takes their place.
#[uniffi::export]
pub fn picked(question: Question, now: Filled, label: String) -> Filled {
    let Filled { mut picked, typed } = now;
    if question.multi {
        match picked.iter().position(|p| *p == label) {
            Some(at) => _ = picked.remove(at),
            None => picked.push(label),
        }
        return Filled { picked, typed };
    }
    let off = typed.trim().is_empty() && picked.contains(&label);
    Filled {
        picked: if off { Vec::new() } else { vec![label] },
        typed: String::new(),
    }
}

/// Question `at` of a request, with what is filled in. Without `at`, the first that is still open.
#[uniffi::export]
pub fn question_page(
    questions: Vec<Question>,
    picked: Vec<Vec<String>>,
    typed: Vec<String>,
    at: Option<u32>,
) -> QuestionPage {
    let questions: Vec<_> = questions.iter().map(Question::asked).collect();
    let half = picked.into_iter().zip(typed);
    let half: Vec<_> = half
        .map(|(picks, typed)| HalfAnswer { picks, typed })
        .collect();
    let p = page(&questions, &half, at.map(|at| at as usize));
    QuestionPage {
        at: p.at as u32,
        label: p.label(),
        back: p.back,
        next: p.next,
        submit: p.submit,
    }
}

#[uniffi::export]
impl Core {
    /// The user opens what a sub-thread showed, so what it said last is read.
    pub fn saw(&self, thread_id: String) {
        lock(&self.inner).saw(&ThreadId(thread_id));
        self.listener.changed();
    }

    /// The request `id` with what is filled in at this moment, wherever that was done; `None` once
    /// it is over. `chat` has it as it was when the screen last changed.
    pub fn begun(&self, id: String) -> Option<Ask> {
        let me = lock(&self.inner);
        Some(me.state.ask(me.state.asked_here(&id)?))
    }

    /// The message box of the open chat, for `dictated`; "" if none is open.
    pub fn message_box(&self) -> String {
        let me = lock(&self.inner);
        let open = me.state.open.as_ref();
        open.and_then(|to| serde_json::to_string(to).ok())
            .unwrap_or_default()
    }

    /// Put dictated words behind what is typed for question `nth` of a request, wherever its card
    /// is by now. If it waits no more, they go into the box `else_to`, the `message_box` as they were
    /// spoken: they are the user's.
    pub fn dictated(&self, id: String, nth: u32, words: String, else_to: String) {
        let mut me = lock(&self.inner);
        let s = &me.state;
        let its = |a: &&Approval| a.approval_id.0 == id;
        // Of a chat that was left only the list of what is asked is here.
        let asked = s.asked_here(&id).or_else(|| {
            let asks = s.asks.values();
            asks.filter_map(|asks| asks.get(&ApprovalId(id.clone())))
                .find(its)
        });
        let Some(to) = asked.map(|a| MessageTo::Answer(a.thread_id.clone(), a.approval_id.clone()))
        else {
            if let Ok(to) = serde_json::from_str(&else_to) {
                me.state.restore(Unsent {
                    text: words.trim().to_owned(),
                    ..Unsent::nothing(to)
                });
                self.save_soon(&mut me);
            }
            drop(me);
            self.listener.changed();
            return;
        };
        let mut half = me
            .state
            .unsent
            .get(&to)
            .map(bunshn_client::unsent::answers_in)
            .unwrap_or_default();
        half.resize(half.len().max(nth as usize + 1), HalfAnswer::default());
        if let Some(h) = half.get_mut(nth as usize) {
            h.typed = [h.typed.trim_end(), words.trim()]
                .into_iter()
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
        }
        me.state.put(bunshn_client::unsent::answer(to, &half));
        self.save_soon(&mut me);
        drop(me);
        self.listener.changed();
    }

    /// Another number each time that a file which is open here may have grown: after each step of
    /// the thread that writes it (`from`, "" for the open one), and once it is done.
    pub fn grown(&self, from: String, path: String) -> Option<u32> {
        let me = lock(&self.inner);
        let s = &me.state;
        let id = match from.is_empty() {
            true => s.open_thread()?.id.clone(),
            false => ThreadId(from),
        };
        let log = s.logs.get(&id)?;
        let file = ShownPlace::File { path, line: None };
        s.being_written(&id, &file).then(|| {
            let steps = log.rows.iter().filter_map(crate::log::step);
            steps.filter(|step| step.ok.is_some()).count() as u32
        })
    }

    /// A file that the sub-thread `thread_id` showed: from its own folder or, if that is gone, as
    /// after a merge, from the folder of the open chat.
    pub async fn document(&self, thread_id: String, path: String) -> Result<FileView, CoreError> {
        let id = ThreadId(thread_id);
        let places = {
            let me = lock(&self.inner);
            let s = &me.state;
            let open = s.open_thread().ok_or_else(|| failed("No thread is open"))?;
            let (its, here) = (s.place(&id).root(), s.place(&open.id).root());
            let inside = model::relative(&path, its);
            let mut places = Vec::new();
            if s.thread(&id).is_some() {
                places.push((id.clone(), inside.clone()));
            }
            if places.is_empty() || its != here {
                places.push((open.id.clone(), model::relative(&inside, here)));
            }
            places
        };
        let which = (id, path);
        for (thread_id, path) in places {
            match self.ask(Request::ReadFile { thread_id, path }).await {
                Ok(Response::File(f)) => {
                    lock(&self.inner).state.gone.remove(&which);
                    self.listener.changed();
                    return FileView::of(f);
                }
                Ok(_) => return Err(failed("Unexpected answer")),
                Err(e) if missing(&e.message) => {}
                Err(e) => return Err(e.into()),
            }
        }
        lock(&self.inner).state.gone.insert(which);
        self.listener.changed();
        Err(failed(GONE))
    }
}

/// The computer says that a file, or the folder it was in, is not there.
fn missing(why: &str) -> bool {
    ["no such path", "workspace is missing"]
        .iter()
        .any(|w| why.starts_with(w))
}
