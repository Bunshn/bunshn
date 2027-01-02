//! Scratchpad tab: pages of Markdown, tasks and drawings that the user and the agents of a thread
//! write together. A thread shares them with its sub-threads. The server keeps them with the
//! thread, not in the project; what is typed is saved every second (`bunshn_client::scratch`).

use std::collections::HashMap;
use std::ops::Range;

use bunshn_client::scratch::{Page, added, follow, replacement};
use bunshn_client::words::scratch_page;
use bunshn_protocol::{MAX_SCRATCH, Request, Response, ScratchPage, ThreadId, page_title};
use gpui_kit::component::{
    Disableable as _, Selectable as _, Sizable as _, Size, WindowExt as _,
    button::{Button, ButtonVariant, ButtonVariants as _},
    input::{Editor, EditorState, InputEvent},
    text::{RangeHighlight, TextView, TextViewState},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::env::EnvId;
use crate::files::{PAGE_PAD, scroll_to_heading};
use crate::image_gallery::label_pictures;
use crate::linked_image;
use crate::settings::{PanelTab, ScratchView};
use crate::sidebar::icon;
use crate::theme::{self, palette};
use crate::timeline::Item;
use crate::{BunshnApp, PANEL_LABELS, net::Reply};

#[derive(Default)]
pub(crate) struct Pads {
    /// By the thread at the top of the tree that shares the pages.
    all: HashMap<ThreadId, Pad>,
    /// The page on show may be newer than its drawing. The window that has the tool draws it.
    pub(crate) stale: bool,
    /// Draws the page again once typing pauses.
    redraw: Option<Task<()>>,
}

struct Pad {
    env: EnvId,
    /// The server has said what there is.
    loaded: bool,
    sheets: Vec<Sheet>,
    /// The page on show; the first one when it is gone.
    shown: i64,
    tabs: ScrollHandle,
}

struct Sheet {
    page: Page,
    /// The text as it is here, typed or arrived.
    now: SharedString,
    /// Made when the page is first shown that way, and dropped with the thread.
    editor: Option<Entity<EditorState>>,
    drawn: Option<Drawn>,
    news: Option<News>,
    /// What the server said while a word was being composed (with whether it was an answer).
    later: Vec<(bool, ScratchPage)>,
}

struct Drawn {
    view: Entity<TextViewState>,
    /// It follows its end, as it is being written.
    follows: bool,
    text: String,
    /// The words of `text` to point out, once it is parsed.
    marks: Option<Vec<Range<usize>>>,
    _parsed: Subscription,
}

/// An agent changed the page, and the user has not looked at it and moved on since.
struct News {
    by: ThreadId,
    /// The text before; `None` for a new page.
    before: Option<SharedString>,
}

impl Pad {
    fn ix(&self) -> usize {
        let shown = self.sheets.iter().position(|s| s.id() == self.shown);
        shown.unwrap_or(0)
    }

    fn sheet(&self) -> Option<&Sheet> {
        self.sheets.get(self.ix())
    }

    fn sheet_mut(&mut self) -> Option<&mut Sheet> {
        let ix = self.ix();
        self.sheets.get_mut(ix)
    }

    fn by_id(&mut self, id: i64) -> Option<&mut Sheet> {
        self.sheets.iter_mut().find(|s| s.id() == id)
    }
}

impl Sheet {
    fn new(page: ScratchPage) -> Self {
        Sheet {
            now: page.text.clone().into(),
            page: Page::new(page),
            editor: None,
            drawn: None,
            news: None,
            later: Vec::new(),
        }
    }

    fn id(&self) -> i64 {
        self.page.kept().id
    }

    /// A word is being composed in the editor: a change of the text now would break it.
    fn composing(&self, window: &mut Window, cx: &mut App) -> bool {
        self.editor.as_ref().is_some_and(|e| {
            e.update(cx, |e, cx| e.marked_text_range(window, cx))
                .is_some()
        })
    }

    /// Put in a text that was not typed in the editor. The cursor stays at its word, that word
    /// where it is on screen, and undo knows the change.
    fn put(&mut self, text: String, window: &mut Window, cx: &mut App) {
        let old = std::mem::replace(&mut self.now, text.into());
        let new = &self.now;
        let (Some(editor), Some((from, to))) = (&self.editor, replacement(&old, new)) else {
            return;
        };
        editor.update(cx, |e, cx| {
            let (selected, reversed) = (e.selected_range(), e.is_selection_reversed());
            let (line, mut scroll) = (e.cursor_position().line, e.scroll_offset());
            e.set_selected_range(from, cx);
            e.replace(new[to].to_owned(), window, cx);
            let [start, end] = [selected.start, selected.end].map(|at| follow(&old, new, at));
            e.set_selected_range_with_direction(start..end, reversed, cx);
            let moved = e.cursor_position().line as f32 - line as f32;
            // shortcut: a wrapped line counts as one row; count rows if the text seen jumps.
            scroll.y -= e.line_height().unwrap_or_default() * moved;
            e.set_scroll_offset(scroll.min(&Point::default()), cx);
        });
    }
}

impl BunshnApp {
    /// The thread at the top of the tree that `id` is in.
    pub(crate) fn top_of(&self, id: &ThreadId) -> ThreadId {
        let mut top = id;
        for _ in 0..16 {
            // A parent that is not shown here still counts.
            match self.threads.iter().find(|t| &t.id == top) {
                Some(t) if t.parent_id.is_some() => top = t.parent_id.as_ref().unwrap_or(top),
                _ => break,
            }
        }
        top.clone()
    }

    fn pad(&self) -> Option<&Pad> {
        self.pads.all.get(&self.top_of(self.selected.as_ref()?))
    }

    fn pad_mut(&mut self) -> Option<&mut Pad> {
        let top = self.top_of(self.selected.as_ref()?);
        self.pads.all.get_mut(&top)
    }

    fn pad_on_show(&self) -> bool {
        self.in_sight(PanelTab::Scratch)
    }

    /// The text of the page on show, and whether some of it can be from the web.
    pub(crate) fn shown_scratch(&self) -> Option<(SharedString, bool)> {
        let sheet = self.pad()?.sheet()?;
        Some((sheet.now.clone(), sheet.page.kept().web))
    }

    /// The pages of the open thread's scratchpad and their titles.
    pub(crate) fn scratch_titles(&self) -> Vec<(i64, String)> {
        let sheets = self.pad().map_or(&[][..], |p| &p.sheets);
        sheets
            .iter()
            .map(|s| (s.id(), page_title(&s.now)))
            .collect()
    }

    /// The title of a page of the open thread's scratchpad, while it is there.
    pub(crate) fn scratch_title(&self, id: i64) -> Option<String> {
        let sheet = self.pad()?.sheets.iter().find(|s| s.id() == id)?;
        Some(page_title(&sheet.now))
    }

    /// The pages that the steps at `range` of the chat wrote on, with their titles. One that a
    /// later step of the turn wrote on again is left to that step.
    pub(crate) fn pages_written(&self, range: &Range<usize>) -> Vec<(i64, String)> {
        let written = |i: &Item| match i {
            Item::Tool(t) if t.ok != Some(false) => {
                let page = scratch_page(&t.name, &t.input_json, t.output.as_deref());
                page.filter(|(_, wrote)| *wrote).map(|(id, _)| id)
            }
            _ => None,
        };
        let mut pages: Vec<i64> = Vec::new();
        for id in self.tl.items[range.clone()].iter().filter_map(written) {
            if !pages.contains(&id) {
                pages.push(id);
            }
        }
        if !pages.is_empty() {
            let rest = self.tl.items[range.end..].iter();
            let later = rest.take_while(|i| !i.is_user()).filter_map(written);
            let later: Vec<i64> = later.collect();
            pages.retain(|id| !later.contains(id));
        }
        let title = |id: i64| Some((id, self.scratch_title(id)?));
        pages.into_iter().filter_map(title).collect()
    }

    /// The icon and name of the agent that writes for a thread; a sub-thread goes by its title.
    fn writer(&self, id: &ThreadId) -> (&'static str, String) {
        let Some(t) = self.threads.iter().find(|t| &t.id == id) else {
            return ("bot", "an agent".into());
        };
        let name = match self.selected.as_ref() == Some(id) {
            true => crate::providers::label(t.provider).to_owned(),
            false => self.thread_label(&id.0),
        };
        (crate::providers::glyph(t.provider), name)
    }

    /// Ask for the open thread's pages if they are not here, and put the other threads' away.
    pub(crate) fn pad_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.selected_thread() else {
            return;
        };
        let (top, env) = (self.top_of(&t.id), self.env_of_project(&t.project_id));
        let env = env.cfg.id.clone();
        for (_, pad) in self.pads.all.iter_mut().filter(|(id, _)| **id != top) {
            for s in &mut pad.sheets {
                (s.editor, s.drawn) = (None, None);
            }
        }
        if !self.pads.all.contains_key(&top) {
            let pad = Pad {
                env,
                loaded: false,
                sheets: Vec::new(),
                shown: 0,
                tabs: ScrollHandle::new(),
            };
            self.pads.all.insert(top.clone(), pad);
            self.pad_fetch(top, None, window, cx);
        } else if self.pads.all[&top].sheets.iter().any(|s| s.news.is_some()) && !self.pad_on_show()
        {
            // Written while another thread was open.
            self.offers.dots.push((PanelTab::Scratch, None));
        }
        self.pad_show(window, cx);
    }

    /// An environment is connected again: ask what changed on the pages that matter now.
    pub(crate) fn pads_back(&mut self, env: &str, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.selected.as_ref().map(|id| self.top_of(id));
        self.pads.all.retain(|top, pad| {
            let saved = |s: &Sheet| s.page.saved(&s.now) && s.later.is_empty();
            pad.env != env || Some(top) == open.as_ref() || !pad.sheets.iter().all(saved)
        });
        let its = self.pads.all.iter().filter(|(_, pad)| pad.env == env);
        let its: Vec<ThreadId> = its.map(|(top, _)| top.clone()).collect();
        for top in its {
            self.pad_fetch(top, None, window, cx);
        }
    }

    /// Ask for a tree's pages: all of them, or because saving one failed. What is typed on them
    /// is saved again after the answer.
    fn pad_fetch(
        &mut self,
        top: ThreadId,
        failed: Option<(i64, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pad) = self.pads.all.get_mut(&top) else {
            return;
        };
        let its = |s: &&mut Sheet| failed.as_ref().is_none_or(|(id, _)| *id == s.id());
        let asked = pad.sheets.iter_mut().filter(its).map(|s| {
            s.page.asked();
            s.id()
        });
        let asked: Vec<i64> = asked.collect();
        let env = pad.env.clone();
        let req = Request::GetScratch {
            thread_id: top.clone(),
        };
        self.request_for(&env, req, window, cx, move |app, reply, window, cx| {
            // Without a reply the connection dropped, and it is asked again at the next.
            let Some(Ok(Response::Scratch(pages))) = reply else {
                if reply.is_some()
                    && let Some(pad) = app.pads.all.get_mut(&top)
                {
                    // What is typed on them is saved again.
                    let asked = pad.sheets.iter_mut().filter(|s| asked.contains(&s.id()));
                    asked.for_each(|s| s.page.answered());
                }
                return reply.map_or((), |r| app.on_reply(Some(r), cx));
            };
            let there = |id: &i64| pages.iter().any(|p| p.id == *id);
            for id in asked.iter().filter(|id| !there(id)) {
                app.pad_gone(&top, *id, window, cx);
            }
            app.error = failed.filter(|(id, _)| there(id)).map(|(_, why)| why);
            for page in pages {
                let answer = asked.contains(&page.id);
                app.pad_page(&top, page, answer, window, cx);
            }
            if let Some(pad) = app.pads.all.get_mut(&top) {
                pad.loaded = true;
            }
            app.pad_show(window, cx);
            cx.notify();
        });
    }

    /// Like `request_to`: the answer goes on in the window that has the editors.
    fn request_for(
        &self,
        env: &str,
        req: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Option<Reply>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.request_to(env, req, window, cx, |app, reply, window, cx| {
            app.in_tool(PanelTab::Scratch, window, cx, |app, window, cx| {
                done(app, reply, window, cx)
            })
        });
    }

    /// The server says how a page is now: as an `answer`, or because someone changed it.
    pub(crate) fn pad_page(
        &mut self,
        top: &ThreadId,
        theirs: ScratchPage,
        answer: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pad) = self.pads.all.get_mut(top) else {
            return;
        };
        let (id, by) = (theirs.id, theirs.by.clone());
        let news = if let Some(sheet) = pad.by_id(id) {
            if sheet.composing(window, cx) {
                return sheet.later.push((answer, theirs));
            }
            if answer {
                sheet.page.answered();
            }
            let before = sheet.now.clone();
            let Some(text) = sheet.page.arrived(&before, theirs) else {
                return;
            };
            sheet.put(text, window, cx);
            let old = sheet.news.take();
            sheet.news = by.map(|by| News {
                by,
                before: old.map_or(Some(before), |old| old.before),
            });
            sheet.news.is_some()
        } else {
            // The first list brings no news.
            let by = by.filter(|_| pad.loaded);
            let news = by.map(|by| News { by, before: None });
            let is_news = news.is_some();
            let at = pad.sheets.partition_point(|s| s.id() < id);
            let sheet = Sheet::new(theirs);
            pad.sheets.insert(at, Sheet { news, ..sheet });
            is_news
        };
        if self.selected.as_ref().map(|id| self.top_of(id)).as_ref() != Some(top) {
            return;
        }
        if news {
            self.offer_tab(PanelTab::Scratch, None, cx);
        }
        self.pad_show(window, cx);
        cx.notify();
    }

    /// A page was deleted.
    pub(crate) fn pad_gone(
        &mut self,
        top: &ThreadId,
        id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(pad) = self.pads.all.get_mut(top) {
            let ix = pad.ix();
            pad.sheets.retain(|s| s.id() != id);
            if pad.shown == id {
                let next = pad.sheets.get(ix).or(pad.sheets.last());
                pad.shown = next.map_or(0, Sheet::id);
            }
            self.pad_show(window, cx);
            cx.notify();
        }
    }

    /// Forget the pages of threads that no longer exist.
    pub(crate) fn forget_gone_pads(&mut self) {
        let tops: Vec<ThreadId> = self.threads.iter().map(|t| self.top_of(&t.id)).collect();
        self.pads.all.retain(|top, _| tops.contains(top));
    }

    /// Send what was typed since the last save.
    pub(crate) fn save_pads(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut later = Vec::new();
        for (top, pad) in &mut self.pads.all {
            for s in pad.sheets.iter_mut().filter(|s| !s.later.is_empty()) {
                if !s.composing(window, cx) {
                    let held = std::mem::take(&mut s.later).into_iter();
                    later.extend(held.map(|(answer, page)| (top.clone(), answer, page)));
                }
            }
        }
        for (top, answer, page) in later {
            self.pad_page(&top, page, answer, window, cx);
        }
        for (env, top, id, req) in self.unsaved_pads() {
            self.request_for(
                &env,
                req,
                window,
                cx,
                move |app, reply, window, cx| match reply {
                    Some(Ok(Response::Scratch(pages))) => {
                        for page in pages {
                            app.pad_page(&top, page, true, window, cx);
                        }
                    }
                    Some(Err(e)) => app.pad_fetch(top, Some((id, e)), window, cx),
                    _ => {}
                },
            );
        }
    }

    /// The saves to send now. At quit they are all that is sent.
    /// shortcut: then a page whose last save has no answer yet is left out, so up to a second of
    /// typing is lost with a slow server; wait for that answer first if it is missed.
    pub(crate) fn unsaved_pads(&mut self) -> Vec<(EnvId, ThreadId, i64, Request)> {
        let mut out = Vec::new();
        for (top, pad) in &mut self.pads.all {
            let up = |e: &crate::env::Env| e.cfg.id == pad.env && e.connected();
            if !self.envs.iter().any(up) {
                continue;
            }
            for s in &mut pad.sheets {
                if let Some(req) = s.page.save(top, &s.now) {
                    out.push((pad.env.clone(), top.clone(), s.id(), req));
                }
            }
        }
        out
    }

    /// Make what the shown page needs on screen: its editor, its drawing or both.
    pub(crate) fn pad_show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on = self.pad_on_show();
        self.pads.stale = !on || !self.at_home(PanelTab::Scratch, window, cx);
        if self.pads.stale {
            if on {
                cx.notify();
            }
            return;
        }
        let view = self.settings.scratch_view;
        let Some(top) = self.selected.as_ref().map(|id| self.top_of(id)) else {
            return;
        };
        let Some(sheet) = self.pads.all.get_mut(&top).and_then(Pad::sheet_mut) else {
            return;
        };
        let id = sheet.id();
        if view != ScratchView::Page && sheet.editor.is_none() {
            let text = sheet.now.clone();
            let editor = cx.new(|cx| {
                EditorState::new(window, cx)
                    .language("markdown")
                    .line_number(true)
                    .searchable(true)
                    .soft_wrap(true)
                    .active_line_only_when_focused(true)
                    .default_value(text)
            });
            cx.subscribe(&editor, move |app, editor, ev: &InputEvent, cx| {
                if let InputEvent::Change = ev {
                    let now = editor.read(cx).value();
                    app.pad_typed(&top, id, now, cx);
                }
            })
            .detach();
            sheet.editor = Some(editor);
        }
        if view != ScratchView::Source && sheet.drawn.is_none() {
            let view = cx.new(|cx| TextViewState::markdown("", cx));
            let parsed = cx.observe(&view, |app, view, cx| app.pad_mark(&view, cx));
            sheet.drawn = Some(Drawn {
                view,
                follows: false,
                text: String::new(),
                marks: None,
                _parsed: parsed,
            });
        }
        self.pad_draw(cx);
    }

    #[cfg(test)]
    pub(crate) fn pad_editor(&self) -> Option<Entity<EditorState>> {
        self.pad()?.sheet()?.editor.clone()
    }

    /// The editors are drawn in `window` from now on. Each is made when its page is shown, from
    /// the text that the page has here.
    pub(crate) fn pad_house(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sheet = self.pad().and_then(Pad::sheet);
        let old = sheet.and_then(|s| s.editor.clone());
        let picked = old.map(|e| e.read(cx).selected_range());
        for s in self.pads.all.values_mut().flat_map(|p| &mut p.sheets) {
            s.editor = None;
        }
        self.pad_show(window, cx);
        let new = self.pad().and_then(Pad::sheet);
        if let Some((e, picked)) = new.and_then(|s| s.editor.clone()).zip(picked) {
            e.update(cx, |e, cx| e.set_selected_range(picked, cx));
        }
    }

    fn pad_typed(&mut self, top: &ThreadId, id: i64, now: SharedString, cx: &mut Context<Self>) {
        let sheet = self.pads.all.get_mut(top).and_then(|p| p.by_id(id));
        // A text that was put there also counts as a change.
        let Some(sheet) = sheet.filter(|s| s.now != now) else {
            return;
        };
        sheet.now = now;
        sheet.news = None;
        self.pads.redraw = Some(cx.spawn(async move |this, cx| {
            let pause = std::time::Duration::from_millis(250);
            cx.background_executor().timer(pause).await;
            let _ = this.update(cx, |app, cx| {
                app.diagrams.sweep(cx);
                app.pad_draw(cx);
            });
        }));
        cx.notify();
    }

    /// Draw the page on show as its text is now, and point out what an agent changed.
    fn pad_draw(&mut self, cx: &mut Context<Self>) {
        if self.settings.scratch_view == ScratchView::Source {
            return;
        }
        let root = self.image_workspace();
        let label = |text: &str| {
            let drawn = |url: &str| {
                let url = linked_image::from_root(url, "");
                linked_image::drawn(&url, root.as_deref())
            };
            label_pictures(text, drawn).into_owned()
        };
        let written = self.shown_page().is_some_and(|id| self.page_written(id));
        let Some(sheet) = self.pad_mut().and_then(Pad::sheet_mut) else {
            return;
        };
        let before = sheet.news.as_ref().and_then(|n| n.before.clone());
        let text = label(&sheet.now);
        let Some(d) = &mut sheet.drawn else {
            return;
        };
        let marks = before.map(|before| added(&label(&before), &text));
        d.marks = Some(marks.unwrap_or_default());
        d.view.update(cx, |v, cx| v.set_text(&text, cx));
        crate::plans::follow_end(&d.view, &mut d.follows, written, cx);
        d.text = text;
        let view = d.view.clone();
        self.pad_mark(&view, cx);
    }

    /// Point out what an agent changed in a drawn page, once its text is parsed.
    fn pad_mark(&mut self, view: &Entity<TextViewState>, cx: &mut Context<Self>) {
        let sheets = self.pads.all.values_mut().flat_map(|p| &mut p.sheets);
        let mut drawn = sheets.filter_map(|s| s.drawn.as_mut());
        let Some(d) = drawn.find(|d| &d.view == view) else {
            return;
        };
        let text = view.read(cx).rendered_text();
        if text.source() != d.text {
            return;
        }
        let Some(marks) = d.marks.take() else {
            return;
        };
        let colour = palette(cx).primary.opacity(0.18);
        let line = |at: &Range<usize>| {
            let start = d.text[..at.start].rfind('\n').map_or(0, |i| i + 1);
            let end = d.text[at.end..].find('\n');
            start..end.map_or(d.text.len(), |i| at.end + i)
        };
        // A mark such as a tick is not text on the page: its line stands for it.
        let seen = marks.iter().filter_map(|at| {
            let words = text.range_for_source(at.clone());
            words.or_else(|| text.range_for_source(line(at)))
        });
        let seen: Vec<_> = seen.map(|r| RangeHighlight::new(r, colour)).collect();
        view.update(cx, |v, cx| {
            let _ = v.set_range_highlights(seen, cx);
        });
    }

    /// The user has seen what is on show, so nothing on it is news any more.
    pub(crate) fn pad_seen(&mut self, cx: &mut Context<Self>) {
        if self.pad_on_show()
            && let Some(sheet) = self.pad_mut().and_then(Pad::sheet_mut)
            && sheet.news.take().is_some()
        {
            self.pad_draw(cx);
        }
    }

    /// The page on show in the scratchpad.
    pub(crate) fn shown_page(&self) -> Option<i64> {
        self.pad()?.sheet().map(Sheet::id)
    }

    /// Turn to a page.
    pub(crate) fn scratch_turn(&mut self, id: i64) {
        if let Some(pad) = self.pad_mut() {
            pad.shown = id;
            pad.tabs.scroll_to_item(pad.ix());
        }
    }

    pub(crate) fn open_scratch(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        if self.pad().and_then(Pad::sheet).map(Sheet::id) != Some(id) {
            self.pad_seen(cx);
        }
        self.scratch_turn(id);
        self.set_panel_tab(PanelTab::Scratch, window, cx);
    }

    fn set_scratch_view(&mut self, view: ScratchView, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.scratch_view = view;
        self.save_settings();
        self.pad_show(window, cx);
        cx.notify();
    }

    /// Add an empty page and write on it, in a tab `width` px wide.
    fn add_scratch(&mut self, width: f32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(top) = self.selected.as_ref().map(|id| self.top_of(id)) else {
            return;
        };
        let Some(env) = self.pads.all.get(&top).map(|p| p.env.clone()) else {
            return;
        };
        window.focus(&self.boards.focus(PanelTab::Scratch).clone(), cx);
        let req = Request::SetScratch {
            thread_id: top.clone(),
            id: None,
            text: String::new(),
            base: 0,
            mark: 0,
        };
        self.request_to(&env, req, window, cx, move |app, reply, window, cx| {
            let Some(Ok(Response::Scratch(pages))) = reply else {
                return app.on_reply(reply, cx);
            };
            for page in pages {
                let id = page.id;
                app.pad_page(&top, page, false, window, cx);
                app.pad_seen(cx);
                app.scratch_turn(id);
            }
            if app.settings.scratch_view == ScratchView::Page {
                app.settings.scratch_view = match width >= PANEL_LABELS {
                    true => ScratchView::Both,
                    false => ScratchView::Source,
                };
            }
            app.pad_show(window, cx);
            let editor = app
                .pad()
                .and_then(Pad::sheet)
                .and_then(|s| s.editor.clone());
            // The user has not gone on elsewhere.
            let waits = app.pad_on_show() && app.boards.focus(PanelTab::Scratch).is_focused(window);
            if let Some(editor) = editor.filter(|_| waits) {
                editor.update(cx, |e, cx| e.focus(window, cx));
            }
            cx.notify();
        });
    }

    fn delete_scratch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = self.pad().and_then(Pad::sheet) else {
            return;
        };
        let (id, title) = (sheet.id(), page_title(&sheet.now));
        let empty = sheet.now.trim().is_empty();
        let Some(top) = self.selected.as_ref().map(|id| self.top_of(id)) else {
            return;
        };
        let delete = move |app: &mut Self, cx: &mut Context<Self>| {
            let thread_id = top.clone();
            app.fire(Request::DeleteScratch { thread_id, id }, cx)
        };
        if empty {
            return delete(self, cx);
        }
        let app = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (app, delete) = (app.clone(), delete.clone());
            alert
                .title(format!("Delete “{title}”?"))
                .description("This cannot be undone.")
                .confirm()
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Cancel")
                .on_ok(move |_, _, cx| {
                    app.update(cx, |app, cx| delete(app, cx));
                    true
                })
        });
    }

    /// Tick a task on the drawn page, or take the tick back.
    fn tick_scratch(
        &mut self,
        on: bool,
        marker: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shown_page().is_some_and(|id| self.page_written(id)) {
            return;
        }
        let Some(sheet) = self.pad_mut().and_then(Pad::sheet_mut) else {
            return;
        };
        // The page may show pictures as labels, or a text from before the last keys.
        let Some(d) = &sheet.drawn else {
            return;
        };
        let at = follow(&d.text, &sheet.now, marker.start + 1);
        if at == 0 || !matches!(sheet.now.get(at - 1..at + 2), Some("[ ]" | "[x]" | "[X]")) {
            return;
        }
        let mut text = sheet.now.to_string();
        text.replace_range(at..at + 1, if on { "x" } else { " " });
        sheet.news = None;
        sheet.put(text, window, cx);
        self.pad_draw(cx);
        cx.notify();
    }

    /// Scroll the page on show to the heading a `#name` link leads to.
    pub(crate) fn scratch_heading(&self, name: &str, cx: &mut Context<Self>) {
        if let Some(d) = self
            .pad()
            .and_then(Pad::sheet)
            .and_then(|s| s.drawn.as_ref())
        {
            scroll_to_heading(&d.view, &d.text, name, cx);
        }
    }

    /// The Scratchpad tab, `width` px wide.
    pub(crate) fn render_scratch(&self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        self.scratch_room.set(match self.settings.scratch_view {
            ScratchView::Both => width / 2.,
            _ => width,
        });
        let pal = palette(cx);
        let note = |text: &'static str| {
            div()
                .p_4()
                .text_size(px(theme::text::MD))
                .text_color(pal.muted_fg)
                .child(text)
                .into_any_element()
        };
        let Some(pad) = self.pad().filter(|p| p.loaded) else {
            return note("Loading…");
        };
        let tabs = pad.sheets.iter().enumerate().map(|(ix, s)| {
            let id = s.id();
            let title = page_title(&s.now);
            let by = s.news.as_ref().map(|n| self.writer(&n.by));
            let tip = match &by {
                Some((_, name)) => format!("{title}: changed by {name}"),
                None => title.clone(),
            };
            let label = div()
                .flex()
                .items_center()
                .gap(px(6.))
                .min_w_0()
                .children(by.map(|(glyph, _)| {
                    icon(glyph)
                        .with_size(Size::Size(px(theme::glyph::SM)))
                        .text_color(pal.primary)
                }))
                .child(div().min_w_0().truncate().child(title));
            crate::panel::page_tab(
                format!("scratch-tab-{id}").into(),
                label,
                ix == pad.ix(),
                &pal,
                None::<fn(&mut Self, &mut Window, &mut Context<Self>)>,
                cx,
            )
            .tooltip(crate::panel::tip(tip))
            .on_click(cx.listener(move |app, _, window, cx| app.open_scratch(id, window, cx)))
        });
        let tabs: Vec<_> = tabs.collect();
        let view = self.settings.scratch_view;
        let ways = [
            (ScratchView::Page, "eye", "Page"),
            (ScratchView::Source, "pencil", "Text"),
            (ScratchView::Both, "columns-2", "Both"),
        ];
        let ways = ways.map(|(v, glyph, tip)| {
            Button::new(SharedString::from(format!("scratch-{glyph}")))
                .icon(icon(glyph))
                .ghost()
                .small()
                .selected(v == view)
                .tooltip(tip)
                .on_click(
                    cx.listener(move |app, _, window, cx| app.set_scratch_view(v, window, cx)),
                )
        });
        let sheet = pad.sheet();
        let written = sheet.is_some_and(|s| self.page_written(s.id()));
        let add = Button::new("scratch-add")
            .icon(icon("plus"))
            .ghost()
            .small()
            .tooltip("New page")
            .on_click(cx.listener(move |app, _, window, cx| app.add_scratch(width, window, cx)));
        let tabs = crate::panel::page_tabs("scratch-tabs", &pad.tabs)
            .flex_initial()
            .children(tabs);
        let bar = crate::panel::toolbar(&pal)
            .flex_nowrap()
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(2.))
                    .child(tabs)
                    .child(add),
            )
            .when(sheet.is_some(), |d| {
                d.child(
                    Button::new("scratch-note")
                        .icon(icon("notebook-pen"))
                        .ghost()
                        .small()
                        .tooltip("Save as note")
                        .on_click(cx.listener(|app, _, window, cx| app.note_of_page(window, cx))),
                )
                .child(
                    Button::new("scratch-delete")
                        .icon(icon("trash"))
                        .ghost()
                        .small()
                        .tooltip("Delete page")
                        .disabled(written)
                        .on_click(cx.listener(|app, _, window, cx| app.delete_scratch(window, cx))),
                )
                .child(div().flex().flex_none().children(ways))
            });
        let Some(sheet) = sheet else {
            return div()
                .flex()
                .flex_col()
                .size_full()
                .child(bar)
                .child(note(
                    "No pages yet. A plan or notes that you and the agent work on show here.",
                ))
                .into_any_element();
        };
        let editor = sheet.editor.as_ref().filter(|_| view != ScratchView::Page);
        let editor = editor.map(|editor| {
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .when(view == ScratchView::Both, |d| {
                    d.border_r_1().border_color(pal.border)
                })
                .font_family(theme::mono())
                .text_size(px(theme::text::SM))
                .child(
                    Editor::new(editor)
                        .readonly(written)
                        .bordered(false)
                        .h_full(),
                )
        });
        let app = cx.weak_entity();
        let drawn = sheet.drawn.as_ref().filter(|_| view != ScratchView::Source);
        let page = drawn.map(|d| {
            let page = TextView::new(&d.view)
                .markdown_extensions(self.scratch_ext.clone())
                .scrollable(true)
                .px(px(PAGE_PAD))
                .py(px(12.))
                .on_task_toggle(move |ev, window, cx| {
                    let (on, marker) = (ev.checked(), ev.marker_range());
                    let _ = app.update(cx, |app, cx| app.tick_scratch(on, marker, window, cx));
                });
            self.chat_row()
                .flex_1()
                .min_w_0()
                .h_full()
                .px_0()
                .child(self.linked(page, Some((PanelTab::Scratch, "")), &pal, cx))
        });
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(bar)
            .when(sheet.now.len() > MAX_SCRATCH, |d| {
                d.child(
                    div()
                        .px_4()
                        .py_1()
                        .text_size(px(theme::text::SM))
                        .bg(pal.muted)
                        .text_color(pal.warning_fg)
                        .child(format!(
                            "Not saved: a page holds {} KB at most.",
                            MAX_SCRATCH / 1024
                        )),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .children(editor)
                    .children(page),
            )
            .children(written.then(|| crate::plans::written_foot(&pal)))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{Request, Response, Role, ScratchPage, ShownPlace, ThreadId};
    use gpui_kit::component::input::EditorState;
    use gpui_kit::{Entity, EntityInputHandler as _, TestAppContext, VisualTestContext};

    use super::{Pad, Sheet};
    use crate::net::{Cmd, Status};
    use crate::place::Strip;
    use crate::settings::{PanelTab, ScratchView};
    use crate::timeline::{Item, ToolItem};
    use crate::{BunshnApp, drawn};

    /// A server with one scratchpad, and the app.
    struct Pads<'a> {
        app: Entity<BunshnApp>,
        cx: &'a mut VisualTestContext,
        asked: async_channel::Receiver<Cmd>,
        pages: Vec<ScratchPage>,
        /// The connection drops before an answer is back.
        lost: bool,
        /// The next request for the pages fails.
        fails: bool,
    }

    impl<'a> Pads<'a> {
        /// Threads `t0` and its sub-thread `t1`, and `t2`; `t0` is open.
        fn new(cx: &'a mut TestAppContext, text: &str) -> Pads<'a> {
            let (app, cx) = drawn::app(cx);
            let (cmds, asked) = async_channel::unbounded();
            let page = ScratchPage {
                id: 1,
                text: text.into(),
                version: 1,
                by: None,
                mark: 0,
                web: false,
            };
            app.update_in(cx, |app, window, cx| {
                app.envs[0].cmds = cmds;
                app.envs[0].status = Status::Connected;
                app.threads = (0..3).map(drawn::working).collect::<Vec<_>>().into();
                app.threads[1].parent_id = Some(app.threads[0].id.clone());
                app.select(ThreadId("t0".into()), window, cx);
            });
            let mut pads = Pads {
                app,
                cx,
                asked,
                pages: vec![page],
                lost: false,
                fails: false,
            };
            pads.serve();
            pads
        }

        /// Answer what was asked; how many saves there were.
        fn serve(&mut self) -> usize {
            let mut saves = 0;
            self.cx.run_until_parked();
            while let Ok(cmd) = self.asked.try_recv() {
                let pages = match cmd.req {
                    Request::GetScratch { .. } if std::mem::take(&mut self.fails) => {
                        let _ = cmd.reply.try_send(Err("busy".into()));
                        continue;
                    }
                    Request::GetScratch { .. } => self.pages.clone(),
                    Request::SetScratch {
                        id: Some(id),
                        text,
                        base,
                        mark,
                        ..
                    } => {
                        saves += 1;
                        let page = self.pages.iter_mut().find(|p| p.id == id).unwrap();
                        if page.version == base {
                            (page.text, page.mark, page.by) = (text, mark, None);
                            page.version += 1;
                        }
                        vec![page.clone()]
                    }
                    Request::SetScratch { id: None, .. } => {
                        let id = self.pages.len() as i64 + 1;
                        let page = ScratchPage {
                            id,
                            text: String::new(),
                            version: 1,
                            by: None,
                            mark: 0,
                            web: false,
                        };
                        self.pages.push(page.clone());
                        vec![page]
                    }
                    _ => continue,
                };
                if !self.lost {
                    let _ = cmd.reply.try_send(Ok(Response::Scratch(pages)));
                }
            }
            self.cx.run_until_parked();
            self.cx.update(|window, cx| window.draw(cx).clear(cx));
            saves
        }

        /// The agent of `t1` writes on a page, or adds it.
        fn agent(&mut self, id: i64, text: &str) {
            let by = Some(ThreadId("t1".into()));
            let version = self
                .pages
                .iter()
                .find(|p| p.id == id)
                .map_or(1, |p| p.version + 1);
            let page = ScratchPage {
                id,
                text: text.into(),
                version,
                by,
                mark: 0,
                web: false,
            };
            self.pages.retain(|p| p.id != id);
            self.pages.push(page.clone());
            self.app.update_in(self.cx, |app, window, cx| {
                app.pad_page(&ThreadId("t0".into()), page, false, window, cx)
            });
            self.serve();
        }

        fn act(
            &mut self,
            f: impl FnOnce(&mut BunshnApp, &mut gpui_kit::Window, &mut gpui_kit::Context<BunshnApp>),
        ) {
            self.app.update_in(self.cx, f);
            self.cx.run_until_parked();
        }

        /// Show page 1 this way, with the cursor at its end.
        fn write(&mut self, view: ScratchView) -> Entity<EditorState> {
            self.act(|app, window, cx| {
                app.settings.scratch_view = view;
                app.set_panel_tab(PanelTab::Scratch, window, cx);
            });
            let editor = self.sheet(|s, _| s.editor.clone().unwrap());
            editor.update(self.cx, |e, cx| {
                let end = e.value().len();
                e.set_selected_range(end..end, cx);
            });
            editor
        }

        fn save(&mut self) -> usize {
            self.act(|app, window, cx| app.save_pads(window, cx));
            self.serve()
        }

        fn sheet<T>(&mut self, f: impl FnOnce(&Sheet, &gpui_kit::App) -> T) -> T {
            let app = self.app.clone();
            app.read_with(self.cx, |app, cx| {
                f(app.pad().and_then(Pad::sheet).unwrap(), cx)
            })
        }

        /// What the panel shows: its tab, unless it is closed, and the tabs with a dot.
        fn panel(&mut self) -> (Option<PanelTab>, Vec<PanelTab>) {
            self.app.read_with(self.cx, |app, _| {
                let p = &app.settings.places;
                (
                    p.dock_open().then(|| p.front(Strip::Dock)),
                    app.offers.dots.iter().map(|(t, _)| *t).collect(),
                )
            })
        }
    }

    #[gpui_kit::test]
    fn the_user_and_an_agent_write_on_one_page(cx: &mut TestAppContext) {
        let mut pads = Pads::new(cx, "# Plan\n\n- [ ] one\n");
        let editor = pads.write(ScratchView::Both);
        // The user types a line, and before it is saved the agent adds one above it.
        editor.update_in(pads.cx, |e, window, cx| e.insert("- [ ] mine", window, cx));
        pads.cx.run_until_parked();
        pads.agent(1, "# Plan\n\nBoth.\n\n- [ ] one\n");
        let both = "# Plan\n\nBoth.\n\n- [ ] one\n- [ ] mine";
        let typed =
            |pads: &mut Pads| editor.read_with(pads.cx, |e, _| (e.value().to_string(), e.cursor()));
        assert_eq!(typed(&mut pads), (both.into(), both.len()));
        assert!(pads.sheet(|s, _| s.news.is_some()));
        assert_eq!(pads.save(), 1);
        assert_eq!(pads.pages[0].text, both);
        // Nothing more to save.
        assert_eq!(pads.save(), 0);

        // The drawn page follows, and a tick on it is typing too.
        let drawn = pads.sheet(|s, cx| {
            let view = &s.drawn.as_ref().unwrap().view;
            view.read(cx).rendered_text().source().to_owned()
        });
        assert_eq!(drawn, both);
        let marker = both.rfind("[ ]").unwrap();
        pads.act(|app, window, cx| app.tick_scratch(true, marker..marker + 3, window, cx));
        let ticked = both.replace("[ ] mine", "[x] mine");
        assert_eq!(typed(&mut pads).0, ticked);
        assert!(pads.sheet(|s, _| s.news.is_none()));
        pads.save();
        assert_eq!(pads.pages[0].text, ticked);
    }

    #[gpui_kit::test]
    fn both_versions_of_a_line_stay_and_a_tick_goes_to_the_new_words(cx: &mut TestAppContext) {
        let mut pads = Pads::new(cx, "- [ ] one\n\nfour");
        let editor = pads.write(ScratchView::Both);
        editor.update_in(pads.cx, |e, window, cx| e.insert(", I say", window, cx));
        pads.act(|app, window, cx| app.tick_scratch(true, 2..5, window, cx));
        pads.agent(1, "- [ ] one, soon\n\nfour tries\nmore");
        let both = "- [x] one, soon\n\nfour, I say\nfour tries\nmore";
        let text = editor.read_with(pads.cx, |e, _| e.value().to_string());
        assert_eq!(text, both);
        assert!(pads.sheet(|s, _| s.news.is_some()));
        pads.save();
        assert_eq!(pads.pages[0].text, both);
    }

    #[gpui_kit::test]
    fn pages_that_cannot_be_had_do_not_stop_the_saves(cx: &mut TestAppContext) {
        let mut pads = Pads::new(cx, "# Plan\n");
        let editor = pads.write(ScratchView::Source);
        editor.update_in(pads.cx, |e, window, cx| e.insert("mine", window, cx));
        pads.cx.run_until_parked();
        pads.fails = true;
        pads.act(|app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.pads_back(&env, window, cx);
        });
        pads.serve();
        assert!(!pads.fails);
        pads.save();
        assert_eq!(pads.pages[0].text, "# Plan\nmine");
    }

    #[gpui_kit::test]
    fn a_change_waits_for_the_word_being_composed(cx: &mut TestAppContext) {
        let mut pads = Pads::new(cx, "# Plan\n");
        let editor = pads.write(ScratchView::Source);
        let text = |pads: &mut Pads| editor.read_with(pads.cx, |e, _| e.value().to_string());
        // What an input method does for Japanese: a word that is not decided yet.
        editor.update_in(pads.cx, |e, window, cx| {
            e.replace_and_mark_text_in_range(None, "か", None, window, cx)
        });
        pads.agent(1, "# Plan B\n");
        pads.save();
        assert_eq!(text(&mut pads), "# Plan\nか");
        editor.update_in(pads.cx, |e, window, cx| {
            e.replace_text_in_range(None, "火", window, cx)
        });
        pads.cx.run_until_parked();
        pads.save();
        assert_eq!(text(&mut pads), "# Plan B\n火");
        assert_eq!(pads.pages[0].text, "# Plan B\n火");
    }

    #[gpui_kit::test]
    fn a_save_whose_answer_got_lost_is_not_doubled(cx: &mut TestAppContext) {
        let mut pads = Pads::new(cx, "# Plan\n");
        let editor = pads.write(ScratchView::Source);
        let kind = |pads: &mut Pads, text: &str| {
            editor.update_in(pads.cx, |e, window, cx| {
                e.insert(text.to_owned(), window, cx)
            });
            pads.cx.run_until_parked();
        };
        kind(&mut pads, "mine");
        pads.lost = true;
        assert_eq!(pads.save(), 1);
        // The user goes on while there is no connection, and an agent has written too.
        kind(&mut pads, "!");
        assert_eq!(pads.save(), 0);
        pads.pages[0].text = "# Plan B\nmine".into();
        pads.pages[0].version += 1;
        pads.lost = false;
        pads.act(|app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.pads_back(&env, window, cx);
        });
        pads.serve();
        pads.save();
        assert_eq!(pads.pages[0].text, "# Plan B\nmine!");
    }

    #[gpui_kit::test]
    fn the_chat_leads_to_each_page_once_a_turn(cx: &mut TestAppContext) {
        let mut pads = Pads::new(cx, "# Plan");
        pads.agent(2, "# Two");
        let step = |tool: &str, input: &str, ok, output: &str| {
            Item::Tool(ToolItem {
                call_id: tool.into(),
                name: format!("mcp__bunshn__scratchpad_{tool}"),
                summary: String::new(),
                input_json: input.into(),
                ok: Some(ok),
                output: Some(output.into()),
                expanded: false,
                shown: Default::default(),
                started_at: 0,
                finished_at: None,
            })
        };
        let edit = |page: i64, ok| step("edit", &format!("{{\"page\":{page}}}"), ok, "");
        let said = |role| Item::message(role, "Hello".into(), 0);
        pads.act(|app, _, _| {
            app.tl.items = vec![
                step("write", r##"{"text":"# Plan"}"##, true, r#"{"page":1}"#),
                step("read", r#"{"page":2}"#, true, ""),
                edit(2, true),
                said(Role::Assistant),
                edit(2, true),
                edit(2, true),
                edit(1, false),
                // A page that was deleted since.
                edit(9, true),
                said(Role::User),
                edit(1, true),
            ];
            assert_eq!(app.pages_written(&(0..3)), [(1, "Plan".to_owned())]);
            assert_eq!(app.pages_written(&(4..8)), [(2, "Two".to_owned())]);
            assert_eq!(app.pages_written(&(9..10)), [(1, "Plan".to_owned())]);
        });
    }

    #[gpui_kit::test]
    fn a_closed_tab_leads_to_the_shown_page_past_an_unread_one(cx: &mut TestAppContext) {
        let mut pads = Pads::new(cx, "# Plan");
        pads.act(|app, window, cx| {
            app.set_panel_tab(PanelTab::Scratch, window, cx);
            app.set_panel_tab(PanelTab::Files, window, cx);
        });
        pads.agent(2, "# Two");
        pads.agent(1, "# Plan for today");
        pads.act(|app, window, cx| {
            let place = ShownPlace::Page(2);
            app.agent_shows(&ThreadId("t0".into()), place, cx);
            assert_eq!(app.pad().and_then(Pad::sheet).unwrap().id(), 1);
            app.close_panel_tab(PanelTab::Files, window, cx);
        });
        assert_eq!(pads.sheet(|s, _| s.id()), 2);
        assert_eq!(pads.panel(), (Some(PanelTab::Scratch), vec![]));
        pads.app.read_with(pads.cx, |app, _| {
            let first = &app.pad().unwrap().sheets[0];
            assert!(first.id() == 1 && first.news.is_some(), "still unread");
            let files = app.settings.places.place(PanelTab::Files);
            assert_eq!(files, None);
        });
    }

    #[gpui_kit::test]
    fn an_agents_page_gets_a_dot_and_does_not_open(cx: &mut TestAppContext) {
        let mut pads = Pads::new(cx, "# Plan");
        let scratch = PanelTab::Scratch;
        pads.agent(1, "# Plan for today");
        assert_eq!(pads.panel(), (None, vec![scratch]));
        assert!(pads.sheet(|s, _| s.news.is_some()));
        // Another tree has other pages. Back, the dot is there again.
        pads.act(|app, window, cx| app.select(ThreadId("t2".into()), window, cx));
        assert_eq!(pads.panel(), (None, vec![]));
        pads.act(|app, window, cx| app.select(ThreadId("t1".into()), window, cx));
        assert_eq!(pads.panel(), (None, vec![scratch]));
        // The user opens it, and stays on a page.
        pads.act(|app, window, cx| app.open_scratch(1, window, cx));
        assert_eq!(pads.panel(), (Some(scratch), vec![]));
        pads.agent(2, "# Two");
        assert_eq!(pads.sheet(|s, _| s.id()), 1);
        // A page that the agent shows waits behind a dot, which leads to it.
        let here = |pads: &mut Pads| (pads.sheet(|s, _| s.id()), pads.panel().1);
        pads.act(|app, _, cx| {
            let place = ShownPlace::Page(2);
            app.agent_shows(&ThreadId("t1".into()), place, cx)
        });
        assert_eq!(here(&mut pads), (1, vec![scratch]));
        pads.act(|app, window, cx| app.pick_tab(scratch, window, cx));
        assert_eq!(here(&mut pads), (2, vec![]));
        // Another tab that the user opened stays, and so does a panel that was closed here.
        pads.act(|app, window, cx| app.set_panel_tab(PanelTab::Diff, window, cx));
        pads.agent(1, "# Plan");
        assert_eq!(pads.panel(), (Some(PanelTab::Diff), vec![scratch]));
        pads.act(|app, window, cx| app.run(crate::keymap::Cmd::ToggleDetails, window, cx));
        pads.agent(1, "# Plan B");
        assert_eq!(pads.panel(), (None, vec![scratch]));
        pads.act(|app, window, cx| app.run(crate::keymap::Cmd::ToggleDetails, window, cx));
        assert_eq!(pads.panel(), (Some(scratch), vec![]));
    }

    #[gpui_kit::test]
    fn a_new_page_takes_the_keyboard_unless_the_user_went_on(cx: &mut TestAppContext) {
        use gpui_kit::Focusable as _;
        let mut p = Pads::new(cx, "# Plan\n");
        for goes_on in [false, true] {
            p.app.update_in(p.cx, |app, window, cx| {
                app.settings.scratch_view = ScratchView::Source;
                app.set_panel_tab(PanelTab::Scratch, window, cx);
                app.add_scratch(900., window, cx);
                if goes_on {
                    app.input.update(cx, |i, cx| i.focus(window, cx));
                }
            });
            p.serve();
            p.app.update_in(p.cx, |app, window, cx| {
                let editor = app.pad_editor().unwrap().read(cx).focus_handle(cx);
                assert_eq!(editor.is_focused(window), !goes_on);
                let box_ = app.input.read(cx).focus_handle(cx);
                assert_eq!(box_.is_focused(window), goes_on);
            });
        }
    }
}
