//! The scratchpad: pages of Markdown that the user and the agents of a thread write together. A
//! thread shares them with its sub-threads. The computer keeps them; what is typed or ticked here
//! is merged with what comes from there (`bunshn_client::scratch`). Without the computer they are
//! only read.

use std::collections::HashMap;
use std::ops::Range;

use bunshn_client::scratch::{self, added, task};
use bunshn_protocol::{
    EphemeralEvent, MAX_SCRATCH, MessageTo, ProtoError, Request, Response, ScratchPage, ThreadId,
    ThreadOrigin, Unsent, page_title,
};
use serde::{Deserialize, Serialize};

use crate::model::{self, DiagramKind, State};
use crate::{Core, CoreError, Inner, Pending, both, draw_diagram, failed, lock};

/// The pages of a thread.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Scratchpad {
    /// The computer has said which there are, or this phone has kept them.
    pub known: bool,
    /// The computer is away, and this phone keeps none of them.
    pub missing: bool,
    /// When they were last up to date, Unix milliseconds, while the computer is away.
    pub saved_at: Option<i64>,
    /// The thread they belong to: the one at the top.
    pub title: String,
    /// "Claude": who is spoken to about a page.
    pub agent: String,
    /// The agent may write on them. That of a side chat may not.
    pub writes: bool,
    pub pages: Vec<PadTab>,
    /// What went wrong last, "" if nothing did.
    pub error: String,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct PadTab {
    pub id: i64,
    pub title: String,
    /// An agent changed it, and the user has not seen that yet.
    pub news: bool,
    /// Goes up with every change of what `Core::scratch_page` gives.
    pub version: u32,
    /// Goes up when its text was changed by more than typing here: read `Core::scratch_text`.
    pub refilled: u32,
}

/// A part of a page, as the phone draws it.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct PadBlock {
    pub is: PadIs,
    /// An agent has just written something in it.
    pub fresh: bool,
    /// How deep it is in a list, 0 at first.
    pub depth: u32,
}

#[derive(uniffi::Enum, Debug, Clone, PartialEq)]
pub enum PadIs {
    /// Markdown, and what it points to, as `Item::Assistant` has it.
    Text {
        text: String,
        images: Vec<String>,
        files: Vec<String>,
    },
    /// `Core::tick` ticks it: `at` and `line` say which one it is.
    Task {
        text: String,
        done: bool,
        at: u32,
        line: String,
    },
    /// `Core::draw` has it drawn, `Core::picture(src)` has its image.
    Diagram {
        src: String,
    },
    Html {
        src: String,
    },
}

#[derive(Default)]
pub struct Pads {
    /// By the thread at the top of the tree that shares the pages.
    all: HashMap<ThreadId, Pad>,
    error: String,
}

#[derive(Default)]
struct Pad {
    /// It is known which pages there are.
    loaded: bool,
    /// This connection was asked for them, or, without one, the phone's storage was.
    asked: bool,
    sheets: Vec<Sheet>,
    /// When what the storage had was up to date; 0 for what came from the computer.
    at: i64,
    /// There is something that the storage does not have.
    dirty: bool,
}

struct Sheet {
    page: scratch::Page,
    /// The text as it is here, typed or arrived.
    now: String,
    /// What the text field was last given or gave: a change may arrive while a key is on its way.
    field: String,
    news: Option<News>,
    version: u32,
    refilled: u32,
}

/// An agent changed the page, and the user has not looked at it and moved on since.
struct News {
    /// The text before; `None` for a new page.
    before: Option<String>,
}

impl Sheet {
    fn new(page: ScratchPage) -> Self {
        Sheet {
            now: page.text.clone(),
            field: page.text.clone(),
            page: scratch::Page::new(page),
            news: None,
            version: 1,
            refilled: 0,
        }
    }

    fn id(&self) -> i64 {
        self.page.kept().id
    }

    fn saved(&self) -> bool {
        self.page.saved(&self.now)
    }

    /// The user changed it: they have seen what was new.
    fn write(&mut self, text: String) {
        self.now = text;
        self.news = None;
        self.version += 1;
    }

    /// The same, but not in the text field.
    fn put(&mut self, text: String) {
        self.write(text);
        self.refilled += 1;
    }
}

/// What was written here and the computer may not have, as the phone keeps it (`kept`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Typed {
    top: ThreadId,
    /// The page as the computer last had it, and the text sent there since.
    page: ScratchPage,
    sent: Option<(u64, String)>,
    now: String,
}

impl Pad {
    fn sheet(&mut self, id: i64) -> Option<&mut Sheet> {
        self.sheets.iter_mut().find(|s| s.id() == id)
    }

    fn saved(&self) -> bool {
        self.sheets.iter().all(Sheet::saved)
    }

    /// How a page is now: as an `answer`, or because someone changed it.
    fn arrived(&mut self, theirs: ScratchPage, answer: bool) {
        self.dirty = true;
        let (id, by_agent) = (theirs.id, theirs.by.is_some());
        let loaded = self.loaded;
        let Some(sheet) = self.sheet(id) else {
            let at = self.sheets.partition_point(|s| s.id() < id);
            let mut sheet = Sheet::new(theirs);
            // The first list brings no news.
            sheet.news = (by_agent && loaded).then_some(News { before: None });
            self.sheets.insert(at, sheet);
            return;
        };
        if answer {
            sheet.page.answered();
        }
        let Some(text) = sheet.page.arrived(&sheet.now, theirs) else {
            return;
        };
        let before = std::mem::replace(&mut sheet.now, text);
        let old = sheet.news.take();
        sheet.news = by_agent.then(|| News {
            before: old.map_or(Some(before), |old| old.before),
        });
        sheet.version += 1;
        sheet.refilled += 1;
    }
}

impl Pads {
    /// Something is typed that the computer may not have.
    pub fn unsaved(&self) -> bool {
        self.all.values().any(|p| !p.saved())
    }

    /// Leave only what the computer may not have.
    pub fn drop_saved(&mut self) {
        self.all.retain(|_, p| !p.saved());
    }

    /// There is no connection any more, or a new one.
    fn ask_again(&mut self) {
        self.all.values_mut().for_each(|p| p.asked = false);
    }

    /// The title of a page and how many of its tasks are done; `None` when it is not known, or,
    /// with `true`, known not to be there.
    pub fn about(&self, top: &ThreadId, id: i64) -> Result<(String, usize, usize), bool> {
        let pad = self.all.get(top).filter(|p| p.loaded).ok_or(false)?;
        let sheet = pad.sheets.iter().find(|s| s.id() == id).ok_or(true)?;
        let tasks: Vec<bool> = tasks(&sheet.now).collect();
        let done = tasks.iter().filter(|done| **done).count();
        Ok((page_title(&sheet.now), done, tasks.len()))
    }

    /// For the storage: the pages as the computer has them, of those that changed.
    pub fn take_changed(&mut self) -> Vec<(ThreadId, Option<Vec<ScratchPage>>)> {
        let its = self.all.iter_mut().filter(|(_, p)| p.loaded && p.at == 0);
        let its = its.map(|(top, p)| {
            let pages = std::mem::take(&mut p.dirty);
            let pages = pages.then(|| p.sheets.iter().map(|s| s.page.kept().clone()).collect());
            (top.clone(), pages)
        });
        its.collect()
    }

    /// For the storage: what is written here and may be nowhere else.
    pub fn typed(&self) -> Vec<Typed> {
        let its = |(top, s): (&ThreadId, &Sheet)| Typed {
            top: top.clone(),
            page: s.page.kept().clone(),
            sent: s.page.sent().cloned(),
            now: s.now.clone(),
        };
        let all = self.all.iter();
        let all = all.flat_map(|(top, p)| p.sheets.iter().map(move |s| (top, s)));
        let mut all: Vec<_> = all.filter(|(_, s)| !s.saved()).map(its).collect();
        all.sort_by(|a, b| (&a.top.0, a.page.id).cmp(&(&b.top.0, b.page.id)));
        all
    }

    /// The app was ended with these. The rest of their pages is not known yet.
    pub fn take_typed(&mut self, typed: Vec<Typed>) {
        for t in typed {
            let sheet = Sheet {
                now: t.now,
                page: scratch::Page::again(t.page.clone(), t.sent),
                ..Sheet::new(t.page)
            };
            self.all.entry(t.top).or_default().sheets.push(sheet);
        }
    }

    /// The storage has none of the pages: what was written here is all there is.
    pub fn only_typed(&mut self, top: &ThreadId, at: i64) {
        if let Some(pad) = self.all.get_mut(top).filter(|p| !p.sheets.is_empty()) {
            // Never 0, which says that the computer has listed them.
            (pad.loaded, pad.at) = (true, at.max(1));
        }
    }

    /// What the storage has of them. The computer may have said more by now.
    pub fn read(&mut self, top: &ThreadId, pages: Vec<ScratchPage>, at: i64) {
        let Some(pad) = self.all.get_mut(top).filter(|p| !p.loaded) else {
            return;
        };
        // What was written here since is newer.
        let typed = |id| pad.sheets.iter().any(|s| s.id() == id);
        let pages: Vec<_> = pages.into_iter().filter(|p| !typed(p.id)).collect();
        pad.sheets.extend(pages.into_iter().map(Sheet::new));
        pad.sheets.sort_by_key(Sheet::id);
        (pad.loaded, pad.at) = (true, at);
    }
}

impl State {
    /// The thread at the top of the tree that `id` is in.
    pub fn top(&self, id: &ThreadId) -> ThreadId {
        let mut top = id;
        for _ in 0..16 {
            match self.thread(top).and_then(|t| t.parent_id.as_ref()) {
                Some(parent) => top = parent,
                None => break,
            }
        }
        top.clone()
    }

    /// It is a side chat, or below one.
    fn beside_the_work(&self, id: &ThreadId) -> bool {
        let mut at = self.thread(id);
        for _ in 0..16 {
            let Some(t) = at else { return false };
            if t.origin == Some(ThreadOrigin::Side) {
                return true;
            }
            at = t.parent_id.as_ref().and_then(|p| self.thread(p));
        }
        false
    }

    fn pad_mut(&mut self, thread: &str) -> Option<&mut Pad> {
        let top = self.top(&ThreadId(thread.to_owned()));
        self.pads.all.get_mut(&top)
    }

    fn sheet_mut(&mut self, thread: &str, page: i64) -> Option<&mut Sheet> {
        self.pad_mut(thread)?.sheet(page)
    }

    /// Forget the pages of threads that are gone.
    pub fn forget_pads(&mut self) {
        let mut all = std::mem::take(&mut self.pads.all);
        all.retain(|top, _| self.thread(top).is_some());
        self.pads.all = all;
    }
}

impl Inner {
    /// Get the pages that the threads of `top` share, unless they are here.
    pub(crate) fn ask_pad(&mut self, top: &ThreadId) {
        // Of the others only what is not saved is worth its memory.
        self.state.pads.all.retain(|t, p| t == top || !p.saved());
        let online = self.online();
        let pad = self.state.pads.all.entry(top.clone()).or_default();
        if std::mem::replace(&mut pad.asked, true) {
            return;
        }
        if online {
            self.fetch_pad(top.clone(), None);
        } else if !pad.loaded && !self.read_kept_pad(top) {
            self.state.pads.only_typed(top, self.kept.at);
        }
    }

    /// Ask for the pages: all of them, or because saving one `failed`. What is typed on them is
    /// saved again after the answer.
    fn fetch_pad(&mut self, top: ThreadId, failed: Option<(i64, String)>) {
        let Some(pad) = self.state.pads.all.get_mut(&top) else {
            return;
        };
        let its = |s: &&mut Sheet| failed.as_ref().is_none_or(|(id, _)| *id == s.id());
        let asked = pad.sheets.iter_mut().filter(its).map(|s| {
            s.page.asked();
            s.id()
        });
        let asked = asked.collect();
        let thread_id = top.clone();
        let what = Pending::Pages(top, asked, failed);
        self.request(Request::GetScratch { thread_id }, what);
    }

    pub(crate) fn have_pages(
        &mut self,
        top: ThreadId,
        asked: Vec<i64>,
        failed: Option<(i64, String)>,
        reply: Result<Response, ProtoError>,
    ) {
        let pages = match reply {
            Ok(Response::Scratch(pages)) => pages,
            Ok(_) => return,
            Err(e) => {
                if let Some(pad) = self.state.pads.all.get_mut(&top) {
                    let asked = pad.sheets.iter_mut().filter(|s| asked.contains(&s.id()));
                    asked.for_each(|s| s.page.answered());
                    // Opened again, the pages are asked for again.
                    pad.asked = pad.loaded;
                }
                self.state.pads.error = e.message;
                // A save finds out what is there too; one that has just failed would again.
                if failed.is_none() {
                    self.save_pads();
                }
                return;
            }
        };
        let gone: Vec<i64> = {
            let Some(pad) = self.state.pads.all.get(&top) else {
                return;
            };
            // Not one that was made since it was asked. What the storage had may be here only now.
            let old = |id: &i64| asked.contains(id) || pad.at > 0;
            let had = pad.sheets.iter().map(Sheet::id);
            let gone = had.filter(|id| old(id) && !pages.iter().any(|p| p.id == *id));
            gone.collect()
        };
        for id in gone {
            self.page_gone(&top, id);
        }
        let Some(pad) = self.state.pads.all.get_mut(&top) else {
            return;
        };
        for page in pages {
            let answer = asked.contains(&page.id);
            pad.arrived(page, answer);
        }
        (pad.loaded, pad.at) = (true, 0);
        self.kept.write_soon();
        match failed {
            // It would only fail again.
            Some((_, why)) => self.state.pads.error = why,
            None => self.save_pads(),
        }
        self.keep_pads(false);
    }

    /// The answer to a save.
    pub(crate) fn page_saved(
        &mut self,
        top: ThreadId,
        id: i64,
        reply: Result<Response, ProtoError>,
    ) {
        match reply {
            Ok(Response::Scratch(pages)) => {
                if let Some(pad) = self.state.pads.all.get_mut(&top) {
                    pages.into_iter().for_each(|p| pad.arrived(p, true));
                    self.kept.write_soon();
                }
                self.save_pads();
                self.keep_pads(false);
            }
            Ok(_) => {}
            Err(e) => self.fetch_pad(top, Some((id, e.message))),
        }
    }

    fn page_gone(&mut self, top: &ThreadId, id: i64) {
        let Some(pad) = self.state.pads.all.get_mut(top) else {
            return;
        };
        if let Some(at) = pad.sheets.iter().position(|s| s.id() == id) {
            let gone = pad.sheets.remove(at);
            pad.dirty = true;
            if !gone.saved() {
                let title = page_title(&gone.now);
                self.state.pads.error =
                    format!("“{title}” was deleted, with what you had just written on it.");
            }
            self.kept.write_soon();
            self.keep_pads(false);
        }
    }

    /// Give the computer what was typed and ticked since the last save.
    pub(crate) fn save_pads(&mut self) {
        if !self.online() {
            return;
        }
        let mut all = Vec::new();
        for (top, pad) in &mut self.state.pads.all {
            for s in &mut pad.sheets {
                if let Some(req) = s.page.save(top, &s.now) {
                    all.push((req, Pending::Page(top.clone(), s.id())));
                }
            }
        }
        for (req, what) in all {
            self.request(req, what);
        }
    }

    /// There is a connection again: ask what changed on the pages that matter now.
    pub(crate) fn pads_back(&mut self) {
        let open = self.state.open_thread().map(|t| self.state.top(&t.id));
        self.state.pads.ask_again();
        let threads = &self.state.threads;
        let pads = &mut self.state.pads.all;
        // What was written for a thread that is gone has nowhere to go.
        pads.retain(|top, p| {
            Some(top) == open.as_ref() || !p.saved() && threads.iter().any(|t| t.id == *top)
        });
        let tops: Vec<ThreadId> = pads.keys().cloned().collect();
        for top in tops {
            if let Some(pad) = self.state.pads.all.get_mut(&top) {
                pad.asked = true;
            }
            self.fetch_pad(top, None);
        }
    }

    pub(crate) fn pads_away(&mut self) {
        self.state.pads.ask_again();
    }

    /// Whether it changed something that is on this phone; `None` if it is about something else.
    pub(crate) fn pad_event(&mut self, e: &EphemeralEvent) -> Option<bool> {
        match e {
            EphemeralEvent::ScratchChanged { thread_id, page } => {
                let pad = self.state.pads.all.get_mut(thread_id);
                // Before the list is here it would look as if this page were all.
                let Some(pad) = pad.filter(|p| p.loaded) else {
                    return Some(false);
                };
                pad.arrived(page.clone(), false);
                self.kept.write_soon();
                Some(true)
            }
            EphemeralEvent::ScratchDeleted { thread_id, id } => {
                let there = self.state.pads.all.contains_key(thread_id);
                self.page_gone(thread_id, *id);
                Some(there)
            }
            _ => None,
        }
    }
}

fn is_fence(line: &str) -> bool {
    line.trim_start().starts_with("```")
}

/// Whether each task of a page is done.
fn tasks(text: &str) -> impl Iterator<Item = bool> {
    let mut fenced = false;
    text.lines().filter_map(move |line| {
        fenced ^= is_fence(line);
        task(line).filter(|_| !fenced).map(|(_, done, _)| done)
    })
}

/// How far in a line is, in steps of a list.
fn depth(line: &str) -> u32 {
    let space = line.chars().take_while(|c| c.is_whitespace());
    let wide: u32 = space.map(|c| if c == '\t' { 4 } else { 1 }).sum();
    (wide / 2).min(6)
}

/// A line of a list that is no task.
fn is_item(line: &str) -> bool {
    let line = line.trim_start();
    let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
    let mark = match rest.len() == line.len() {
        true => rest.strip_prefix(['-', '*', '+']),
        false => rest.strip_prefix(['.', ')']),
    };
    mark.is_some_and(|r| r.starts_with([' ', '\t']))
}

/// A Markdown file in the parts that the phone draws. Not for the UI thread.
#[uniffi::export]
pub fn file_page(text: String) -> Vec<PadBlock> {
    parts(&text, &[])
}

/// A page in the parts that the phone draws, with those marked that hold one of the `fresh` places.
fn parts(text: &str, fresh: &[Range<usize>]) -> Vec<PadBlock> {
    let mut out: Vec<PadBlock> = Vec::new();
    // The part that is being read, and where it is.
    let mut open: Option<(Range<usize>, bool)> = None;
    let is_new = |at: &Range<usize>| fresh.iter().any(|f| f.start < at.end && at.start < f.end);
    let end = |open: &mut Option<(Range<usize>, bool)>, out: &mut Vec<PadBlock>| {
        let Some((at, under)) = open.take() else {
            return;
        };
        let block = text[at.clone()].trim_end();
        let first = block.lines().next().unwrap_or_default();
        // Alone, a list that is deep in another would be read as code.
        let (block, depth) = match under && is_item(first) {
            true => {
                let cut = first.len() - first.trim_start().len();
                let line = |l: &str| {
                    let own = l.len() - l.trim_start().len();
                    l.get(own.min(cut)..).unwrap_or(l.trim_start()).to_owned()
                };
                let lines: Vec<String> = block.lines().map(line).collect();
                (lines.join("\n"), depth(first))
            }
            false => (block.to_owned(), 0),
        };
        let is = if let Some((_, src)) = model::diagram(&block) {
            PadIs::Diagram {
                src: src.to_owned(),
            }
        } else if let Some(src) = model::html(&block) {
            PadIs::Html {
                src: src.to_owned(),
            }
        } else {
            let r = model::refs(&model::table(&block));
            PadIs::Text {
                text: r.text,
                images: r.images,
                files: r.files,
            }
        };
        let fresh = is_new(&at);
        out.push(PadBlock { is, fresh, depth });
    };
    let in_table = |line: &str| line.trim_start().starts_with('|');
    let (mut at, mut fenced, mut table) = (0, false, false);
    // In the list of a task, and right under one.
    let (mut after_task, mut under_task) = (false, false);
    for whole in text.split_inclusive('\n') {
        let line = whole.trim_end_matches(['\n', '\r']);
        let here = at..at + line.len();
        at += whole.len();
        if fenced {
            if let Some((its, _)) = &mut open {
                its.end = here.end;
            }
            if is_fence(line) {
                fenced = false;
                end(&mut open, &mut out);
            }
            continue;
        }
        if line.trim().is_empty() {
            end(&mut open, &mut out);
            under_task = false;
            continue;
        }
        if let Some((mark, done, words)) = task(line) {
            end(&mut open, &mut out);
            out.push(PadBlock {
                is: PadIs::Task {
                    text: line[words..].to_owned(),
                    done,
                    at: (here.start + mark) as u32,
                    line: line.to_owned(),
                },
                fresh: is_new(&here),
                depth: depth(line),
            });
            (after_task, under_task) = (true, true);
            continue;
        }
        // Words that go on under a task are its own.
        under_task &= line.starts_with([' ', '\t']);
        under_task &= !is_item(line) && !is_fence(line) && !in_table(line);
        if under_task
            && let Some(PadBlock {
                is: PadIs::Task { text, .. },
                fresh,
                ..
            }) = out.last_mut()
        {
            *text += " ";
            *text += line.trim();
            *fresh |= is_new(&here);
            continue;
        }
        if is_fence(line) || (open.is_some() && table != in_table(line)) {
            end(&mut open, &mut out);
        }
        fenced = is_fence(line);
        table = in_table(line);
        match &mut open {
            Some((its, _)) => its.end = here.end,
            None => open = Some((here, after_task)),
        }
        after_task &= line.starts_with([' ', '\t']);
        under_task = false;
    }
    end(&mut open, &mut out);
    out
}

/// `text` with another title: the first line with words, which keeps its marks.
fn renamed(text: &str, title: &str) -> String {
    let title = title.trim();
    let words = |l: &&str| l.contains(char::is_alphanumeric);
    let line = text.lines().find(words);
    let plain = |l: &&str| !is_fence(l) && !l.trim_start().starts_with('|') && task(l).is_none();
    let Some(line) = line.filter(plain) else {
        return format!("# {title}\n\n{}", text.trim_start_matches('\n'));
    };
    let start = line.as_ptr() as usize - text.as_ptr() as usize;
    let marks = line.len()
        - line
            .trim_start_matches(|c: char| !c.is_alphanumeric())
            .len();
    let rest = line.trim_end();
    let tail = rest.trim_end_matches(['*', '`']).len();
    let (before, after) = (&text[..start + marks], &text[start + tail..]);
    format!("{before}{title}{after}")
}

/// Two changes of `base` in one text, by the rules of `scratch::Page`.
fn merged(base: &str, ours: &str, theirs: &str) -> String {
    let page = |text: &str, version| ScratchPage {
        id: 0,
        text: text.to_owned(),
        version,
        by: None,
        mark: 0,
        web: false,
    };
    let both = scratch::Page::new(page(base, 0)).arrived(ours, page(theirs, 1));
    both.unwrap_or_else(|| ours.to_owned())
}

/// Where the cursor at `at` of `old` is in `new`, in UTF-16 units.
#[uniffi::export]
pub fn follow_cursor(old: String, new: String, at: u32) -> u32 {
    let mut units = 0;
    let its = old.char_indices().find(|(_, c)| {
        let here = units >= at;
        units += c.len_utf16() as u32;
        here
    });
    let byte = its.map_or(old.len(), |(i, _)| i);
    let to = scratch::follow(&old, &new, byte).min(new.len());
    let to = (0..=to).rev().find(|i| new.is_char_boundary(*i));
    new[..to.unwrap_or(0)].encode_utf16().count() as u32
}

/// What is said to the agent about a page.
fn said_about(id: i64, title: &str, words: &str) -> String {
    format!("About scratchpad page {id} (“{title}”): {words}")
}

#[uniffi::export]
impl Core {
    /// Get the pages that a thread shares. From then on `scratchpad` knows them.
    pub fn read_scratchpad(&self, thread_id: String) {
        let mut me = lock(&self.inner);
        let top = me.state.top(&ThreadId(thread_id));
        me.ask_pad(&top);
        me.state.pads.error.clear();
        drop(me);
        self.listener.changed();
    }

    pub fn scratchpad(&self, thread_id: String) -> Scratchpad {
        let me = lock(&self.inner);
        let id = ThreadId(thread_id);
        let top = me.state.top(&id);
        let pads = &me.state.pads;
        let pad = pads.all.get(&top);
        let sheets = pad.map_or(&[][..], |p| &p.sheets);
        let known = pad.is_some_and(|p| p.loaded);
        let away = !me.online();
        let tab = |s: &Sheet| PadTab {
            id: s.id(),
            title: page_title(&s.now),
            news: s.news.is_some(),
            version: s.version,
            refilled: s.refilled,
        };
        let long = sheets.iter().any(|s| s.now.len() > MAX_SCRATCH);
        Scratchpad {
            known,
            missing: away && !known && !me.reads_pad(&top),
            saved_at: pad
                .filter(|p| away && p.loaded)
                .map(|p| if p.at > 0 { p.at } else { me.kept.at }),
            title: me.state.title(&MessageTo::Thread(top)),
            agent: me.state.agent_of(&id).to_owned(),
            writes: !me.state.beside_the_work(&id),
            pages: sheets.iter().map(tab).collect(),
            error: if long {
                let kb = MAX_SCRATCH / 1024;
                format!("A page holds at most {kb} KB: it is saved again once it is shorter.")
            } else {
                pads.error.clone()
            },
        }
    }

    /// A page as it is drawn. Not for the UI thread: a long one takes a moment.
    pub fn scratch_page(&self, thread_id: String, page: i64) -> Vec<PadBlock> {
        let (now, before) = {
            let mut me = lock(&self.inner);
            let Some(sheet) = me.state.sheet_mut(&thread_id, page) else {
                return Vec::new();
            };
            let before = sheet.news.as_ref().and_then(|n| n.before.clone());
            (sheet.now.clone(), before)
        };
        let fresh = before.map_or(Vec::new(), |before| added(&before, &now));
        parts(&now, &fresh)
    }

    /// The text of a page, for a text field.
    pub fn scratch_text(&self, thread_id: String, page: i64) -> String {
        let mut me = lock(&self.inner);
        let sheet = me.state.sheet_mut(&thread_id, page);
        sheet.map_or(String::new(), |s| {
            s.field.clone_from(&s.now);
            s.now.clone()
        })
    }

    /// The text field has this now.
    pub fn scratch_typed(&self, thread_id: String, page: i64, text: String) {
        let mut me = lock(&self.inner);
        let Some(s) = me.state.sheet_mut(&thread_id, page) else {
            return;
        };
        let mixed = s.field != s.now;
        let both = match mixed {
            true => merged(&s.field, &text, &s.now),
            false => text.clone(),
        };
        s.field = text;
        match mixed {
            true => s.put(both),
            false => s.write(both),
        }
        me.state.pads.error.clear();
        self.save_soon(&mut me);
        drop(me);
        self.listener.changed();
    }

    /// Tick a task, or take the tick back.
    pub fn tick(&self, thread_id: String, page: i64, at: u32, line: String) {
        let mut me = lock(&self.inner);
        if !me.online() {
            return;
        }
        let Some(s) = me.state.sheet_mut(&thread_id, page) else {
            return;
        };
        let Some((mark, done, _)) = task(&line) else {
            return;
        };
        // It may have moved since it was drawn.
        let mut found = Vec::new();
        let mut start = 0;
        for l in s.now.split('\n') {
            if l.trim_end_matches('\r') == line {
                found.push(start + mark);
            }
            start += l.len() + 1;
        }
        let at = match &found[..] {
            [only] => *only,
            all if all.contains(&(at as usize)) => at as usize,
            _ => return,
        };
        let mut text = s.now.clone();
        text.replace_range(at..at + 1, if done { " " } else { "x" });
        s.put(text);
        me.state.pads.error.clear();
        me.save_pads();
        drop(me);
        self.listener.changed();
    }

    /// The user has seen what is new on a page.
    pub fn scratch_seen(&self, thread_id: String, page: i64) {
        let mut me = lock(&self.inner);
        let sheet = me.state.sheet_mut(&thread_id, page);
        let Some(s) = sheet.filter(|s| s.news.is_some()) else {
            return;
        };
        s.news = None;
        s.version += 1;
        drop(me);
        self.listener.changed();
    }

    /// Add an empty page, and say which it is.
    pub async fn add_scratch(&self, thread_id: String) -> Result<i64, CoreError> {
        let top = lock(&self.inner).state.top(&ThreadId(thread_id));
        let req = Request::SetScratch {
            thread_id: top.clone(),
            id: None,
            text: String::new(),
            base: 0,
            mark: 0,
        };
        let Response::Scratch(pages) = self.ask(req).await? else {
            return Err(failed("Unexpected answer"));
        };
        let id = pages.first().map(|p| p.id);
        {
            let mut me = lock(&self.inner);
            if let Some(pad) = me.state.pads.all.get_mut(&top) {
                pages.into_iter().for_each(|p| pad.arrived(p, false));
            }
        }
        self.listener.changed();
        id.ok_or_else(|| failed("Unexpected answer"))
    }

    pub fn rename_scratch(&self, thread_id: String, page: i64, title: String) {
        let mut me = lock(&self.inner);
        if let Some(s) = me.state.sheet_mut(&thread_id, page) {
            s.put(renamed(&s.now, &title));
            me.save_pads();
        }
        drop(me);
        self.listener.changed();
    }

    /// Delete a page for good.
    pub async fn delete_scratch(&self, thread_id: String, page: i64) -> Result<(), CoreError> {
        let top = lock(&self.inner).state.top(&ThreadId(thread_id));
        let req = Request::DeleteScratch {
            thread_id: top.clone(),
            id: page,
        };
        self.ask(req).await?;
        {
            let mut me = lock(&self.inner);
            // The user has said yes to losing what is on it.
            if let Some(pad) = me.state.pads.all.get_mut(&top) {
                pad.sheets.retain(|s| s.id() != page);
                pad.dirty = true;
            }
        }
        self.listener.changed();
        Ok(())
    }

    /// Say something to the agent of a thread about a page. Not to `send` it, or without a
    /// connection, it goes into the message box of the thread.
    pub fn say_about_page(&self, thread_id: String, page: i64, words: String, send: bool) {
        let words = words.trim();
        if words.is_empty() {
            return;
        }
        let mut me = lock(&self.inner);
        let title = me.state.sheet_mut(&thread_id, page);
        let title = title.map_or(String::new(), |s| page_title(&s.now));
        let to = MessageTo::Thread(ThreadId(thread_id));
        let text = said_about(page, &title, words);
        // The agent is to read what is on it now.
        me.save_pads();
        if send && me.online() {
            me.post(Unsent {
                text,
                ..Unsent::nothing(to)
            });
        } else {
            // It does not go by itself any more.
            me.state.waits.remove(&to);
            let now = me.state.typed(&to);
            let setup = me.state.setup_to_keep(&to);
            me.state.put(Unsent {
                text: both(&now.text, &text),
                setup,
                ..now
            });
            me.save();
        }
        drop(me);
        self.listener.changed();
    }

    /// Have a diagram of a page drawn, unless it is.
    pub fn draw(&self, src: String) {
        let mut me = lock(&self.inner);
        if me.state.diagrams.contains_key(&src) {
            return;
        }
        let kind = match src.trim_start().starts_with("<svg") {
            true => DiagramKind::Svg,
            false => DiagramKind::Mermaid,
        };
        draw_diagram(&mut me, &self.inner, &self.listener, kind, src);
    }
}
