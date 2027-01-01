//! Find in the open thread (Ctrl+F), and going to a message that a search found (`search.rs`).
//!
//! What is loaded is looked through here, so new messages count at once; the server looks through
//! the messages before that (`Request::FindInThread`), and going to one of those loads the pages
//! up to it. A message on screen has the matches of its drawn text; until it is drawn, those of
//! its Markdown.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::Duration;

use bunshn_client::find::{self as text, Term};
use bunshn_client::review::GAP;
use bunshn_protocol::{FoundMessage, Request, Response, Role, ThreadId, ThreadStatus};
use gpui_kit::component::{
    Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    text::{RangeHighlight, RenderedText},
};
use gpui_kit::*;

use crate::timeline::{Item, Row};
use crate::windows::KeepWindow as _;
use crate::{BunshnApp, View, theme::palette};

/// How long typing pauses before the server is asked.
pub(crate) const PAUSE: Duration = Duration::from_millis(150);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    /// A message that is not loaded, by its id.
    Older(i64),
    /// A loaded one, by its [`Item::key`].
    Loaded(u64),
}

/// A message to load up to and show, at its n-th match.
struct Goal {
    id: i64,
    nth: u32,
    /// A tool call after that message to show instead.
    call: Option<String>,
}

/// What the matches in the loaded messages were counted for.
#[derive(Clone, Copy, PartialEq)]
struct Counted {
    query: u64,
    items: usize,
    first: Option<i64>,
    drawn: u64,
}

pub(crate) struct Find {
    input: Entity<InputState>,
    pub(crate) open: bool,
    terms: Vec<Term>,
    /// Only this message is marked: the one a search led to.
    only: Option<u64>,
    /// Grows with every change of what to find.
    query: u64,
    /// Matches in messages that are not loaded, which were asked for up to `asked`.
    older: Vec<FoundMessage>,
    asked: Option<i64>,
    answered: bool,
    loaded: Vec<(u64, u32)>,
    counted: Option<Counted>,
    /// The match gone to, by its message and its place in it.
    at: Option<(Place, u32)>,
    /// The first match is still to be gone to.
    start: bool,
    back: bool,
    goal: Option<Goal>,
    /// Grows with every change of what is marked, and how.
    look: u64,
    /// The match gone to still has to be scrolled to, once its text is drawn.
    reveal: Cell<bool>,
    /// The number of matches in the drawn text of messages, and how often that changed.
    drawn: RefCell<HashMap<u64, u32>>,
    drawn_changes: Cell<u64>,
    /// What each text view was marked for.
    marked: RefCell<HashMap<EntityId, (RenderedText, u64)>>,
}

impl Find {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<BunshnApp>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in thread"));
        cx.subscribe(&input, |app, _, ev: &InputEvent, cx| match ev {
            InputEvent::Change => app.find_typed(cx),
            InputEvent::PressEnter { shift, .. } => app.find_step(*shift, cx),
            _ => {}
        })
        .detach();
        Self {
            input,
            open: false,
            terms: Vec::new(),
            only: None,
            query: 0,
            older: Vec::new(),
            asked: None,
            answered: false,
            loaded: Vec::new(),
            counted: None,
            at: None,
            start: false,
            back: false,
            goal: None,
            look: 0,
            reveal: Cell::new(false),
            drawn: Default::default(),
            drawn_changes: Cell::new(0),
            marked: Default::default(),
        }
    }

    /// Look for something else, or for nothing.
    fn set(&mut self, terms: Vec<Term>) {
        self.start = !terms.is_empty();
        self.terms = terms;
        self.only = None;
        self.query += 1;
        self.look += 1;
        self.older.clear();
        self.asked = None;
        self.answered = false;
        self.loaded.clear();
        self.counted = None;
        self.at = None;
        self.goal = None;
        self.reveal.set(false);
        self.drawn.borrow_mut().clear();
    }

    /// Every message with matches, oldest first.
    fn places(&self) -> Vec<(Place, u32)> {
        let older = self.older.iter().map(|f| (Place::Older(f.id), f.count));
        let loaded = self.loaded.iter().map(|&(key, n)| (Place::Loaded(key), n));
        older.chain(loaded).collect()
    }

    /// The number of the match gone to, and of all.
    fn count(&self) -> (Option<u32>, u32) {
        let places = self.places();
        let all = places.iter().map(|(_, n)| n).sum();
        let at = self.at.and_then(|(place, nth)| {
            let i = places.iter().position(|(p, _)| *p == place)?;
            Some(places[..i].iter().map(|(_, n)| n).sum::<u32>() + nth + 1)
        });
        (at, all)
    }

    /// The match after the one gone to, or before it, around the ends.
    fn next(&self, back: bool) -> Option<(Place, u32)> {
        let places = self.places();
        let last = |i: usize| (places[i].0, places[i].1 - 1);
        let end = places.len().checked_sub(1)?;
        let Some((i, nth)) = self
            .at
            .and_then(|(p, nth)| Some((places.iter().position(|(q, _)| *q == p)?, nth)))
        else {
            return Some(if back { last(end) } else { (places[0].0, 0) });
        };
        Some(match back {
            true if nth > 0 => (places[i].0, nth - 1),
            true => last(i.checked_sub(1).unwrap_or(end)),
            false if nth + 1 < places[i].1 => (places[i].0, nth + 1),
            false => (places[(i + 1) % places.len()].0, 0),
        })
    }

    /// Whether the matches in this message are marked; with the one gone to, if it is there.
    fn marks(&self, key: u64) -> Option<Option<u32>> {
        let on = !self.terms.is_empty() && self.only.map_or(self.open, |only| only == key);
        let here = |(place, nth)| (place == Place::Loaded(key)).then_some(nth);
        on.then(|| self.at.and_then(here))
    }
}

impl BunshnApp {
    pub(crate) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.view != View::Chat || self.selected.is_none() || self.palette.is_some() {
            return;
        }
        if !self.find.open {
            // The chat is not there behind a maximised panel.
            self.settings.panel_max = false;
            self.unmark(cx);
            self.find.open = true;
            self.find_typed(cx);
        }
        // The field is focused once it is there.
        let input = self.find.input.clone();
        cx.defer_at(window, move |_, window, cx| {
            input.update(cx, |i, cx| {
                i.focus(window, cx);
                i.select_all(window, cx);
            })
        });
        cx.notify();
    }

    pub(crate) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.open {
            window.focus(&self.chat_focus, cx);
        }
        self.leave_find(cx);
        cx.notify();
    }

    /// Nothing is looked for or marked any more.
    pub(crate) fn leave_find(&mut self, cx: &mut Context<Self>) {
        self.unmark(cx);
        self.find.open = false;
    }

    fn unmark(&mut self, cx: &mut Context<Self>) {
        self.find.set(Vec::new());
        self.find.marked.borrow_mut().clear();
        for view in self.tl.md.borrow().values() {
            view.update(cx, |v, cx| v.clear_range_highlights(cx));
        }
    }

    fn find_typed(&mut self, cx: &mut Context<Self>) {
        let typed = self.find.input.read(cx).value();
        let terms: Vec<Term> = text::literal(&typed).into_iter().collect();
        // Enter also says that the text changed.
        if terms == self.find.terms {
            return;
        }
        if terms.is_empty() {
            self.unmark(cx);
        } else {
            self.find.set(terms);
        }
        cx.notify();
    }

    pub(crate) fn find_step(&mut self, back: bool, cx: &mut Context<Self>) {
        self.find.back = back;
        if let Some((place, nth)) = self.find.next(back) {
            self.find_go(place, nth, cx);
        }
        cx.notify();
    }

    fn find_go(&mut self, place: Place, nth: u32, cx: &mut Context<Self>) {
        self.find.goal = None;
        self.find.start = false;
        match place {
            Place::Loaded(key) => self.show_match(key, nth),
            Place::Older(id) => {
                self.find.at = Some((place, nth));
                self.find.goal = Some(Goal {
                    id,
                    nth,
                    call: None,
                });
                self.seek(cx);
            }
        }
    }

    /// Show a message that a search found, with what it was searched for.
    pub(crate) fn open_hit(
        &mut self,
        thread: ThreadId,
        message: Option<i64>,
        query: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_thread(thread.clone(), window, cx);
        // It stays on the other thread while dictating.
        if self.selected.as_ref() == Some(&thread)
            && let Some(id) = message
        {
            self.settings.panel_max = false;
            self.find.set(text::terms(query));
            self.find.start = false;
            // Once the thread's messages are there, `load` goes on from here.
            self.find.goal = Some(Goal {
                id,
                nth: 0,
                call: None,
            });
        }
    }

    /// Open the thread's chat at a message, or at a tool call that came after it (`message` is
    /// then the one to load back to).
    pub(crate) fn show_in_chat(
        &mut self,
        thread: ThreadId,
        message: Option<i64>,
        call: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_thread(thread.clone(), window, cx);
        if self.selected.as_ref() != Some(&thread) || (message.is_none() && call.is_none()) {
            return;
        }
        self.settings.panel_max = false;
        self.find.goal = Some(Goal {
            id: message.unwrap_or(i64::MAX),
            nth: 0,
            call,
        });
        // A thread that is loading goes on from here in `load`.
        if !self.loading {
            self.seek(cx);
        }
    }

    /// Go to the message looked for, or load the page before the loaded ones.
    pub(crate) fn seek(&mut self, cx: &mut Context<Self>) {
        let Some(goal) = &self.find.goal else { return };
        let (id, nth) = (goal.id, goal.nth);
        let goal_call = goal.call.is_some();
        if let Some(call) = goal.call.clone() {
            let found = (self.tl.items.iter())
                .position(|i| matches!(i, Item::Tool(t) if t.call_id == call));
            if let Some(ix) = found {
                self.find.goal = None;
                self.reveal_item(ix);
                return;
            }
        }
        let key = self.tl.items.iter().find_map(|i| match i {
            Item::Msg { id: Some(m), .. } if *m == id => Some(i.key()),
            _ => None,
        });
        if let Some(key) = key {
            self.find.goal = None;
            if !self.find.open {
                self.find.only = Some(key);
            }
            self.show_match(key, nth);
        } else if self.tl.more
            // A call with no message to load back to: as far back as it takes.
            && ((goal_call && id == i64::MAX) || self.tl.first_id.is_some_and(|first| first > id))
        {
            self.load_earlier(cx);
        } else {
            // It is gone.
            self.find.goal = None;
        }
    }

    /// Scroll the chat to a loaded item, also one that a line or a folded turn holds.
    fn reveal_item(&mut self, ix: usize) {
        let working = self
            .selected_thread()
            .is_some_and(|t| t.status == ThreadStatus::Working);
        self.sync_timeline(working);
        self.tl_list.pause_following_tail();
        self.asked.hold.held.set(false);
        let is_it =
            |row: &Row| matches!(row, Row::User(a, _) | Row::Item(a) | Row::Step(a) if a.ix == ix);
        let its_line = |row: &Row| match row {
            Row::Line(a, ..) => (self.tl_laid.lines.get(a.ix)).is_some_and(|l| l.iter().any(is_it)),
            _ => false,
        };
        // What the chat leaves out (a card shows it, or its turn is folded) is found at the row
        // before it, which is in the same turn: its user message always shows.
        let before = |row: &Row| matches!(row, Row::User(a, _) | Row::Item(a) if a.ix <= ix);
        let rows = || self.tl_rows.iter().map(|r| &r.row);
        let row = (rows().position(is_it))
            .or_else(|| rows().position(its_line))
            .or_else(|| rows().rposition(before));
        if let Some(item_ix) = row {
            self.tl_list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
        }
    }

    /// Open the report of a sub-thread, if the message is one.
    fn unfold(&mut self, key: u64) {
        let item = self.tl.items.iter().find(|i| i.key() == key);
        if let Some(kid) = item.and_then(Item::report).map(|r| r.id.clone()) {
            self.tl.group_open.insert(key, true);
            self.report_read(&kid, key);
        }
    }

    /// Bring a loaded message on screen, also one that the chat folds away, at its n-th match.
    fn show_match(&mut self, key: u64, nth: u32) {
        self.find.at = Some((Place::Loaded(key), nth));
        self.find.look += 1;
        self.find.reveal.set(true);
        self.tl.shown = Some(key);
        self.unfold(key);
        let working = self
            .selected_thread()
            .is_some_and(|t| t.status == ThreadStatus::Working);
        self.sync_timeline(working);
        self.tl_list.pause_following_tail();
        self.asked.hold.held.set(false);
        let is_it = |row: &Row| matches!(row, Row::User(a, _) | Row::Item(a) if a.key == key);
        let Some(row) = self.tl_rows.iter().position(|r| is_it(&r.row)) else {
            return;
        };
        let view = self.tl_list.viewport_bounds();
        let on_screen = self
            .tl_list
            .bounds_for_item(row)
            .is_some_and(|b| b.intersects(&view));
        // Then its text scrolls to the line of the match, if that is not in view.
        if !on_screen {
            self.tl_list.scroll_to(ListOffset {
                item_ix: row,
                offset_in_item: px(0.),
            });
        }
    }

    /// Count the matches again when messages came, and go to the first one after typing.
    pub(crate) fn sync_find(&mut self, cx: &mut Context<Self>) {
        if !self.find.open || self.find.terms.is_empty() || self.loading {
            return;
        }
        self.find_older(cx);
        let first = self.tl.first_id;
        let counted = Counted {
            query: self.find.query,
            items: self.tl.items.len(),
            first,
            drawn: self.find.drawn_changes.get(),
        };
        if self.find.counted != Some(counted) {
            self.find.counted = Some(counted);
            self.find
                .older
                .retain(|f| first.is_none_or(|first| f.id < first));
            let was = match self.find.at {
                Some((Place::Loaded(key), _)) => {
                    self.find.loaded.iter().position(|(k, _)| *k == key)
                }
                _ => None,
            };
            let (terms, drawn) = (&self.find.terms, self.find.drawn.borrow());
            let count = |item: &Item| {
                let Item::Msg {
                    role, text, key, ..
                } = item
                else {
                    return None;
                };
                if *role == Role::System {
                    return None;
                }
                let n = drawn.get(key).copied();
                let n =
                    n.unwrap_or_else(|| terms[0].find_in(&text::shown(*role, text)).len() as u32);
                (n > 0).then_some((*key, n))
            };
            let loaded: Vec<(u64, u32)> = self.tl.items.iter().filter_map(count).collect();
            drop(drawn);
            self.find.loaded = loaded;
            self.find_place(was, cx);
        }
        if self.find.start {
            self.find_first(cx);
        }
    }

    /// Keep to the match gone to after the matches were counted again; `was` is where its
    /// message was among the loaded ones.
    fn find_place(&mut self, was: Option<usize>, cx: &mut Context<Self>) {
        let Some((place, nth)) = self.find.at else {
            return;
        };
        match place {
            // Loaded without going there, by scrolling up.
            Place::Older(id) if self.find.goal.is_none() => {
                let key = self.tl.items.iter().find_map(|i| match i {
                    Item::Msg {
                        id: Some(m), key, ..
                    } if *m == id => Some(*key),
                    _ => None,
                });
                if let Some(key) = key {
                    self.find.at = Some((Place::Loaded(key), nth));
                }
            }
            Place::Older(_) => {}
            Place::Loaded(key) => match self.find.loaded.iter().find(|(k, _)| *k == key) {
                Some(&(_, n)) => self.find.at = Some((place, nth.min(n - 1))),
                // Drawn, it has no match: it was in the address of a link, say. On to the next.
                None => {
                    self.find.at = None;
                    let next = was.and_then(|i| {
                        let i = if self.find.back { i.checked_sub(1)? } else { i };
                        self.find.loaded.get(i).copied()
                    });
                    match next {
                        Some((key, n)) => {
                            let nth = if self.find.back { n - 1 } else { 0 };
                            self.show_match(key, nth);
                        }
                        None => {
                            let back = self.find.back;
                            self.find_step(back, cx);
                        }
                    }
                }
            },
        }
    }

    /// Go to the first match from the top of the view on, else to the last one before it.
    fn find_first(&mut self, cx: &mut Context<Self>) {
        let top = self.tl_list.logical_scroll_top().item_ix;
        let on_top = self.tl_rows.iter().skip(top).find_map(|r| match r.row {
            Row::User(a, _) | Row::Item(a) => Some(a.key),
            _ => None,
        });
        let start = self.tl.items.iter().position(|i| Some(i.key()) == on_top);
        let below = self.tl.items.iter().skip(start.unwrap_or(0)).find_map(|i| {
            let key = i.key();
            self.find
                .loaded
                .iter()
                .any(|(k, _)| *k == key)
                .then_some(key)
        });
        if let Some(key) = below {
            self.find_go(Place::Loaded(key), 0, cx);
        } else if !self.find.loaded.is_empty() || self.find.answered {
            self.find.start = false;
            if let Some((place, nth)) = self.find.next(true) {
                self.find_go(place, nth, cx);
            }
        }
    }

    /// Have the server look through the messages before the loaded ones, once typing pauses.
    fn find_older(&mut self, cx: &mut Context<Self>) {
        let (Some(thread_id), Some(first), true) =
            (self.selected.clone(), self.tl.first_id, self.tl.more)
        else {
            self.find.older.clear();
            self.find.answered = true;
            return;
        };
        if self.find.asked.is_some_and(|asked| asked >= first) {
            return;
        }
        self.find.asked = Some(first);
        self.find.answered = false;
        let query = self.find.query;
        let text = self.find.input.read(cx).value().to_string();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            this.update(cx, |app, cx| {
                if app.find.query != query {
                    return;
                }
                let ask = Request::FindInThread {
                    thread_id,
                    text,
                    before: Some(first),
                };
                app.request(ask, cx, move |app, reply, cx| {
                    if app.find.query != query {
                        return;
                    }
                    match reply {
                        Some(Ok(Response::Found(found))) => app.find.older = found,
                        Some(Err(e)) => app.error = Some(e),
                        _ => {}
                    }
                    app.find.answered = true;
                    app.find.counted = None;
                    cx.notify();
                });
            })
            .ok();
        })
        .detach();
    }

    /// The background of a match, and of the one gone to.
    fn mark_colours(&self, cx: &App) -> (Hsla, Hsla) {
        let pal = palette(cx);
        (pal.primary.opacity(0.22), pal.warning_fg.opacity(0.5))
    }

    /// Mark the matches in the drawn text of an agent's message. Cheap when nothing changed.
    pub(crate) fn mark_message(&self, id: &str, key: u64, body: &str, cx: &mut Context<Self>) {
        let Some(current) = self.find.marks(key) else {
            return;
        };
        let views = self.message_views(id, body);
        let mut marked = self.find.marked.borrow_mut();
        let mut texts = Vec::with_capacity(views.len());
        for (view, source) in views {
            let text = view.read(cx).rendered_text();
            // Not parsed yet. This runs again when it is.
            if text.source() != source {
                return;
            }
            texts.push((view, text));
        }
        let look = self.find.look;
        if texts
            .iter()
            .all(|(v, t)| marked.get(&v.entity_id()) == Some(&(t.clone(), look)))
        {
            return;
        }
        let found: Vec<_> = texts
            .iter()
            .map(|(_, t)| text::marks(t.as_str(), &self.find.terms))
            .collect();
        let all = found.iter().map(Vec::len).sum::<usize>() as u32;
        let current = current.map(|n| n.min(all.saturating_sub(1)) as usize);
        let (some, one) = self.mark_colours(cx);
        let mut before = 0;
        for ((view, text), ranges) in texts.into_iter().zip(found) {
            marked.insert(view.entity_id(), (text, look));
            let here = current.and_then(|n| n.checked_sub(before));
            before += ranges.len();
            view.update(cx, |v, cx| {
                let marks = ranges.iter().enumerate().map(|(i, r)| {
                    RangeHighlight::new(r.clone(), if here == Some(i) { one } else { some })
                });
                let _ = v.set_range_highlights(marks, cx);
                if let Some(r) = here.and_then(|i| ranges.get(i))
                    && self.find.reveal.take()
                {
                    let _ = v.reveal_range(r.clone(), cx);
                }
            });
        }
        if self.find.open && self.find.drawn.borrow_mut().insert(key, all) != Some(all) {
            self.find.drawn_changes.update(|n| n + 1);
            let app = cx.entity();
            cx.defer(move |cx| app.update(cx, |_, cx| cx.notify()));
        }
    }

    /// What the user wrote, with the matches in it marked. The parts of a message with comments
    /// (`review::parts`) count as one text, as in `text::shown`.
    pub(crate) fn marked_text(&self, key: u64, parts: &[String], cx: &App) -> Vec<AnyElement> {
        let Some(current) = self.find.marks(key) else {
            return parts.iter().map(|p| p.clone().into_any_element()).collect();
        };
        let ranges = text::marks(&parts.join(GAP), &self.find.terms);
        let current = current.map(|n| (n as usize).min(ranges.len().saturating_sub(1)));
        let colours = self.mark_colours(cx);
        let mut from = 0;
        let mut out = Vec::new();
        for part in parts {
            // The matches in this part, by their place in it.
            let marks = ranges.iter().enumerate().filter_map(|(i, r)| {
                let start = r.start.max(from) - from;
                let end = r.end.min(from + part.len()).saturating_sub(from);
                (start < end).then_some((start..end, current == Some(i)))
            });
            out.push(self.marked_part(part, marks.collect(), colours));
            from += part.len() + GAP.len();
        }
        out
    }

    /// Text with these ranges marked; `true` is the match gone to, which is scrolled to.
    fn marked_part(
        &self,
        text: &str,
        ranges: Vec<(std::ops::Range<usize>, bool)>,
        (some, one): (Hsla, Hsla),
    ) -> AnyElement {
        let line = ranges.iter().find(|(_, at)| *at).map(|(r, _)| r.start);
        let marks = ranges.into_iter().map(|(r, at)| {
            let style = HighlightStyle {
                background_color: Some(if at { one } else { some }),
                ..Default::default()
            };
            (r, style)
        });
        let shown = StyledText::new(text.to_owned()).with_highlights(marks);
        let Some(line) = line.filter(|_| self.find.reveal.take()) else {
            return shown.into_any_element();
        };
        // Drawn after the text, it knows where the line is.
        let (layout, list) = (shown.layout().clone(), self.tl_list.clone());
        let reveal = canvas(
            move |_, window, cx| {
                let Some(at) = layout.position_for_index(line) else {
                    return;
                };
                window.defer(cx, move |window, _| {
                    let view = list.viewport_bounds();
                    if at.y < view.top() || at.y + px(40.) > view.bottom() {
                        list.scroll_by(at.y - view.top() - view.size.height / 3.);
                        window.refresh();
                    }
                });
            },
            |_, _, _, _| {},
        );
        div()
            .child(shown)
            .child(reveal.absolute().size_0())
            .into_any_element()
    }

    /// The field above the chat, which covers no match.
    pub(crate) fn render_find(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.find.open {
            return None;
        }
        let pal = palette(cx);
        let (at, all) = self.find.count();
        let more = if self.find.answered { "" } else { "+" };
        let count = match at {
            _ if self.find.terms.is_empty() => String::new(),
            _ if all == 0 && !self.find.answered => "…".into(),
            Some(at) => format!("{at} of {all}{more}"),
            None => format!("{all}{more}"),
        };
        let step = |id: &'static str, glyph: &str, tip: &'static str, back: bool| {
            Button::new(id)
                .icon(crate::sidebar::icon(glyph))
                .ghost()
                .xsmall()
                .disabled(all == 0)
                .tooltip(tip)
                .on_click(cx.listener(move |app, _, _, cx| app.find_step(back, cx)))
        };
        let bar = div()
            .id("find")
            .flex_none()
            .self_end()
            .my(px(8.))
            .mr(px(20.))
            .flex()
            .items_center()
            .gap(px(4.))
            .p(px(6.))
            .rounded(px(8.))
            .border_1()
            .border_color(pal.input)
            .bg(pal.popover)
            .child(
                div()
                    .w(px(200.))
                    .child(Input::new(&self.find.input).small()),
            )
            .child(
                div()
                    .min_w(px(56.))
                    .flex()
                    .justify_center()
                    .text_size(px(crate::theme::text::SM))
                    .text_color(pal.muted_fg)
                    .child(count),
            )
            .child(step(
                "find-prev",
                "chevron-up",
                "Previous (Shift+Enter)",
                true,
            ))
            .child(step("find-next", "chevron-down", "Next (Enter)", false))
            .child(
                Button::new("find-close")
                    .icon(crate::sidebar::icon("x"))
                    .ghost()
                    .xsmall()
                    .tooltip("Close (Esc)")
                    .on_click(cx.listener(|app, _, window, cx| app.close_find(window, cx))),
            );
        Some(bar.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    // The one that `gpui_kit::test` writes, not itself.
    use core::prelude::v1::test;

    use bunshn_protocol::{ChildReport, Message, Timeline};
    use gpui_kit::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::timeline::TimelineState;

    fn said(id: i64, role: Role, text: &str) -> Message {
        Message {
            id,
            thread_id: ThreadId("t1".into()),
            role,
            text: text.into(),
            created_at: id,
            message_id: None,
        }
    }

    /// The app with a thread that has these messages.
    fn chat(
        messages: Vec<Message>,
        cx: &mut TestAppContext,
    ) -> (Entity<BunshnApp>, &mut VisualTestContext) {
        let (app, cx) = crate::drawn::app(cx);
        cx.simulate_resize(size(px(1000.), px(700.)));
        app.update(cx, |app, cx| {
            app.threads = vec![crate::drawn::working(1)];
            app.threads[0].status = ThreadStatus::Idle;
            app.selected = Some(app.threads[0].id.clone());
            let page = Timeline {
                messages,
                tool_calls: Vec::new(),
                approvals: Vec::new(),
                plan: None,
                plan_after_message_id: None,
                handoffs: Vec::new(),
                notes: Vec::new(),
            };
            app.tl = TimelineState::from_page(page, false, 0);
            app.loading = false;
            cx.notify();
        });
        draw(cx);
        (app, cx)
    }

    /// Until nothing more happens: Markdown is parsed, drawn and then counted again.
    fn draw(cx: &mut VisualTestContext) {
        for _ in 0..4 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
    }

    fn count(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) -> (Option<u32>, u32) {
        draw(cx);
        app.read_with(cx, |app, _| app.find.count())
    }

    fn look_for(app: &Entity<BunshnApp>, text: &str, cx: &mut VisualTestContext) {
        let input = app.read_with(cx, |app, _| app.find.input.clone());
        let text = text.to_owned();
        cx.update(|window, cx| input.update(cx, |i, cx| i.set_value(text, window, cx)));
        app.update(cx, |app, cx| app.find_typed(cx));
    }

    #[gpui_kit::test]
    fn find_counts_what_is_drawn_and_goes_round(cx: &mut TestAppContext) {
        let (app, cx) = chat(
            vec![
                said(1, Role::User, "a Needle in a needlework"),
                // Drawn, it has one: the address of a link is not in sight.
                said(
                    2,
                    Role::Assistant,
                    "the **needle** [here](https://x.test/needle)",
                ),
                said(3, Role::System, "needle"),
                said(4, Role::Assistant, "nothing"),
            ],
            cx,
        );
        cx.update(|window, cx| {
            crate::keymap::bind(&Default::default(), cx);
            let chat = app.read(cx).chat_focus.clone();
            window.focus(&chat, cx);
        });
        // All of it is drawn.
        app.update(cx, |app, _| {
            app.settings.chat_detail = crate::settings::ChatDetail::ShowAll
        });
        cx.simulate_keystrokes(crate::keymap::Cmd::Find.defaults()[0]);
        draw(cx);
        assert!(app.read_with(cx, |app, _| app.find.open));
        assert!(cx.update(|window, cx| {
            let input = app.read(cx).find.input.clone();
            input.read(cx).focus_handle(cx).is_focused(window)
        }));
        look_for(&app, "needle", cx);
        let (at, all) = count(&app, cx);
        assert_eq!(all, 3, "two of the user, one of the agent, none of the app");
        assert!(at.is_some(), "typing goes to a match");
        let mut seen = vec![at.unwrap()];
        for _ in 0..3 {
            cx.simulate_keystrokes("enter");
            seen.push(count(&app, cx).0.unwrap());
        }
        let first = seen[0];
        assert_eq!(seen, [first, first % 3 + 1, (first + 1) % 3 + 1, first]);
        cx.simulate_keystrokes("shift-enter");
        assert_eq!(count(&app, cx).0.unwrap(), (first + 1) % 3 + 1);

        // A message that comes meanwhile counts, and the place stays.
        let at = count(&app, cx).0;
        app.update(cx, |app, cx| {
            let new = Item::message(Role::Assistant, "one more needle".into(), 5);
            app.tl.items.push(new);
            cx.notify();
        });
        assert_eq!(count(&app, cx), (at, 4));

        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(app.read_with(cx, |app, _| !app.find.open && app.find.terms.is_empty()));
    }

    #[gpui_kit::test]
    fn a_match_in_a_folded_report_opens_it(cx: &mut TestAppContext) {
        let report = ChildReport {
            title: "needle",
            id: "01890a5d-ac96-774b-bcce-b302099a8057",
            ok: true,
            reply: Some("a **needle**"),
            ..Default::default()
        };
        let sent = bunshn_protocol::with_attachments(&["/d/needle.png".into()], "a needle");
        let all = vec![
            said(1, Role::User, &sent),
            said(2, Role::User, &report.to_string()),
        ];
        let (app, cx) = chat(all, cx);
        app.update_in(cx, |app, window, cx| {
            app.settings.panel_max = true;
            app.open_find(window, cx);
            assert!(!app.settings.panel_max, "the chat is in sight");
        });
        look_for(&app, "needle", cx);
        // Neither the path of the file nor the heading of the report.
        assert_eq!(count(&app, cx).1, 2);
        app.update(cx, |app, cx| {
            app.find_go(Place::Loaded(app.tl.items[1].key()), 0, cx)
        });
        assert_eq!(count(&app, cx), (Some(2), 2));
        app.read_with(cx, |app, _| {
            assert!(app.tl.group_open.values().any(|open| *open));
            assert!(!app.find.reveal.get(), "its line was scrolled to");
        });
    }

    #[gpui_kit::test]
    fn comments_on_lines_are_looked_through_without_their_code(cx: &mut TestAppContext) {
        use bunshn_client::review::{Comment, join};
        let comment = |text: &str| Comment {
            text: text.into(),
            ..Comment::new("needle.rs", 1..=1, false, vec!["+needle".into()])
        };
        let sent = join("a needle", &[comment("no"), comment("this needle")]);
        let (app, cx) = chat(vec![said(1, Role::User, &sent)], cx);
        app.update_in(cx, |app, window, cx| app.open_find(window, cx));
        look_for(&app, "needle", cx);
        assert_eq!(count(&app, cx).1, 2);
        app.update(cx, |app, cx| {
            app.find_go(Place::Loaded(app.tl.items[0].key()), 1, cx)
        });
        assert_eq!(count(&app, cx), (Some(2), 2));
        app.read_with(cx, |app, _| {
            assert!(!app.find.reveal.get(), "the comment was scrolled to");
        });
    }

    #[gpui_kit::test]
    fn matches_that_are_not_loaded_come_first(cx: &mut TestAppContext) {
        let (app, cx) = chat(vec![said(900, Role::User, "needle")], cx);
        app.update_in(cx, |app, window, cx| app.open_find(window, cx));
        look_for(&app, "needle", cx);
        assert_eq!(count(&app, cx), (Some(1), 1));
        app.update(cx, |app, _| {
            app.find.older = vec![
                FoundMessage { id: 3, count: 2 },
                FoundMessage { id: 8, count: 1 },
            ];
            assert_eq!(app.find.count(), (Some(4), 4));
            assert_eq!(app.find.next(true), Some((Place::Older(8), 0)));
            assert_eq!(app.find.next(false), Some((Place::Older(3), 0)));
        });
    }

    #[gpui_kit::test]
    fn a_hit_shows_also_where_the_chat_folds_it_away(cx: &mut TestAppContext) {
        let mut all = vec![said(1, Role::User, "go")];
        all.extend((2..80).map(|i| said(i, Role::Assistant, &format!("step {i}\n\nmore"))));
        let (app, cx) = chat(all, cx);
        app.update(cx, |app, cx| {
            app.find.set(text::terms("\"step 5\""));
            app.find.goal = Some(Goal {
                id: 5,
                nth: 0,
                call: None,
            });
            app.seek(cx);
            cx.notify();
        });
        draw(cx);
        app.read_with(cx, |app, _| {
            let key = app.tl.shown.expect("it was gone to");
            let row = app
                .tl_rows
                .iter()
                .position(|r| matches!(r.row, Row::Item(a) if a.key == key))
                .expect("it is listed");
            let drawn = app.tl_list.bounds_for_item(row).expect("it is drawn");
            assert!(drawn.intersects(&app.tl_list.viewport_bounds()));
            assert_eq!(app.find.only, Some(key), "only there is it marked");
            assert!(!app.find.reveal.get(), "its line was scrolled to");
        });
    }
}
