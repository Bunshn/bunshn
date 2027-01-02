//! Editing in the Files tab's viewer. A file is saved when the user leaves the editor or presses
//! Ctrl+S; the server takes it only if the file still is what they started from. What an agent or
//! another device wrote meanwhile is put together with the user's text (`bunshn_client::edit`),
//! and both versions stand in the editor where they changed the same lines. Text that is not
//! saved outlives its tab, the thread on screen and the app.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use bunshn_client::edit::{Arrived, Base, Edit, Keep, Place, changed, moved, plain};
use bunshn_client::here::Edited;
use bunshn_protocol::{FileText, Request, Response, ThreadId, ThreadStatus, Written};
use gpui_kit::component::{
    Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    input::{
        EditorState, InputEvent, LineDecoration, LineDecorationProvider, RopeExt as _, Spacer,
        SpacerProvider,
    },
};
use gpui_kit::*;

use crate::BunshnApp;
use crate::net::Reply;
use crate::settings::PanelTab;
use crate::sidebar::icon;
use crate::theme::{self, Palette, palette};
use crate::windows::KeepWindow as _;

/// A file, by the thread that it was opened in and its path there.
pub(crate) type Key = (ThreadId, String);

/// How many of the editor's rows a bar over a version takes.
const BAR: usize = 2;

/// Every open file that can be edited, and those closed or left with text that is not saved.
#[derive(Default)]
pub(crate) struct Edits {
    all: HashMap<Key, Open>,
    /// Counts what the list on the disk has to follow, and what it has.
    news: u64,
    written: u64,
}

pub(crate) struct Open {
    edit: Edit,
    /// What is typed, while no editor shows it.
    text: String,
    env: String,
    /// The folder that the thread works in. In another one, the path is another file.
    folder: String,
    /// There is text that the server may not have.
    unsaved: bool,
    /// The user left the editor, or pressed Ctrl+S: save as soon as that can be.
    wanted: bool,
    /// Close the tab once it is saved.
    closing: bool,
    /// Text from the last run of the app, not touched yet: it is not saved by itself.
    restored: bool,
    /// The version that another client saved while a save was on its way.
    newer: Option<String>,
    /// The thread's agent did something since the file was read.
    by_agent: bool,
    /// Why it is not saved.
    error: Option<String>,
    marks: Rc<RefCell<Marks>>,
    /// Finds the changed lines once the user stops typing.
    look: Option<Task<()>>,
}

/// What the editor shows beside the text.
#[derive(Default)]
struct Marks {
    changed: Vec<Range<usize>>,
    places: Vec<Place>,
    /// The number of lines.
    lines: usize,
}

/// Where the bars of a clash go: over a line, or under the last one.
#[derive(Debug, Clone, Copy, PartialEq)]
enum At {
    /// This many rows over it.
    Over(usize, usize),
    Under(usize),
}

/// The bar of the user's version, and that of the other one.
fn bars(p: &Place, lines: usize) -> [At; 2] {
    let theirs = p.line + p.ours;
    match p.ours {
        // Both stand over the same line.
        0 => [At::Over(p.line, 2 * BAR), At::Over(theirs, BAR)],
        _ if theirs < lines => [At::Over(p.line, BAR), At::Over(theirs, BAR)],
        _ => [At::Over(p.line, BAR), At::Under(lines.saturating_sub(1))],
    }
}

struct Tint(Rc<RefCell<Marks>>);

fn ours(pal: &Palette) -> Hsla {
    pal.info
}

fn theirs(pal: &Palette) -> Hsla {
    pal.warning
}

impl LineDecorationProvider for Tint {
    fn line_decorations(&self, rows: Range<usize>, cx: &App) -> Vec<LineDecoration> {
        let (marks, pal) = (self.0.borrow(), palette(cx));
        let band = |lines: Range<usize>, colour: Hsla| {
            let seen = lines.start.max(rows.start)..lines.end.min(rows.end);
            seen.map(move |row| LineDecoration::new(row).with_background(colour))
        };
        let changed = marks.changed.iter();
        let mut out: Vec<_> = changed
            .flat_map(|c| band(c.clone(), pal.primary.opacity(0.10)))
            .collect();
        for p in &marks.places {
            let at = p.line + p.ours;
            out.extend(band(p.line..at, ours(&pal).opacity(0.12)));
            out.extend(band(at..at + p.theirs, theirs(&pal).opacity(0.12)));
        }
        out
    }
}

impl SpacerProvider for Tint {
    fn spacers(&self, _: Range<usize>, _: &App) -> Vec<Spacer> {
        let marks = self.0.borrow();
        let mut out = Vec::new();
        for p in &marks.places {
            let [a, b] = bars(p, marks.lines);
            let both = p.ours == 0;
            for at in [Some(a), (!both).then_some(b)].into_iter().flatten() {
                out.push(match at {
                    At::Over(line, rows) => Spacer::above(line, rows),
                    At::Under(line) => Spacer::below(line, BAR),
                });
            }
        }
        out
    }
}

/// Put `text` in the editor with the cursor and the view at the lines where they are now.
pub(crate) fn put_text(
    editor: &Entity<EditorState>,
    text: &str,
    window: &mut Window,
    cx: &mut App,
) {
    editor.update(cx, |e, cx| {
        let old = plain(&e.value());
        if old == text {
            return;
        }
        let (mut at, mut scroll) = (e.cursor_position(), e.scroll_offset());
        at.line = moved(&old, text, at.line as usize) as u32;
        if let (Some(rows), Some(height)) = (e.visible_row_range(), e.line_height())
            && scroll.y < px(0.)
        {
            let now = moved(&old, text, rows.start);
            scroll.y -= height * (now as f32 - rows.start as f32);
        }
        e.set_value(text.to_owned(), window, cx);
        let at = e.text().position_to_offset(&at);
        e.set_selected_range(at..at, cx);
        e.set_scroll_offset(scroll, cx);
    });
}

impl BunshnApp {
    fn edit_folder(&self, id: &ThreadId) -> Option<String> {
        let t = self.threads.iter().find(|t| t.id == *id)?;
        Some(self.thread_dir(t))
    }

    fn edit_env(&self, id: &ThreadId) -> Option<&crate::env::Env> {
        let t = self.threads.iter().find(|t| t.id == *id)?;
        Some(self.env_of_project(&t.project_id))
    }

    /// The editor that shows the file.
    fn edit_box(&self, key: &Key) -> Option<Entity<EditorState>> {
        self.file_editor(&key.0, &key.1)
    }

    /// What is typed in the file, shown or not.
    fn edit_text(&self, key: &Key, cx: &App) -> Option<String> {
        match self.edit_box(key) {
            Some(e) => Some(plain(&e.read(cx).value())),
            None => self.edits.all.get(key).map(|o| o.text.clone()),
        }
    }

    pub(crate) fn unsaved(&self, id: &ThreadId, path: &str) -> bool {
        let o = self.edits.all.get(&(id.clone(), path.to_owned()));
        o.is_some_and(|o| o.unsaved)
    }

    /// Whether the file is one that can be edited, as last read.
    pub(crate) fn editing(&self, key: &Key) -> bool {
        self.edits.all.contains_key(key)
    }

    /// What is typed in a file that is not saved.
    pub(crate) fn unsaved_text(&self, key: &Key) -> Option<String> {
        let o = self.edits.all.get(key).filter(|o| o.unsaved)?;
        Some(o.text.clone())
    }

    /// Whether the user can type in the file now.
    fn can_type(&self, key: &Key) -> bool {
        let o = self.edits.all.get(key);
        o.is_some_and(|o| o.edit.clash().is_none()) && !self.being_written(key)
    }

    /// The files of the thread with text that is not saved.
    pub(crate) fn unsaved_of(&self, id: &ThreadId) -> Vec<String> {
        let all = self.edits.all.iter();
        let its = all.filter(|((t, _), o)| t == id && o.unsaved);
        let mut its: Vec<_> = its.map(|((_, p), _)| p.clone()).collect();
        its.sort();
        its
    }

    /// The server's answer to `ReadFile` is `f`. Gives what the editor has to show.
    pub(crate) fn edit_read(
        &mut self,
        key: &Key,
        f: &FileText,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String {
        let text = plain(f.text.as_deref().unwrap_or_default());
        // One that this device cannot give back as it was is only read.
        let version = f.version.clone().filter(|_| plain(&text) == text);
        let now = self.edit_text(key, cx);
        let folder = self.edit_folder(&key.0).unwrap_or_default();
        let env = self.edit_env(&key.0).map(|e| e.cfg.id.clone());
        let moved = self.edits.all.get(key).is_some_and(|o| o.folder != folder);
        if moved {
            self.edit_lost(key, window, cx);
        }
        let Some(o) = self.edits.all.get_mut(key) else {
            if let Some(version) = version {
                let edit = Edit::new(Base {
                    version: Some(version),
                    text: text.clone(),
                });
                let o = Open {
                    edit,
                    text: String::new(),
                    env: env.unwrap_or_default(),
                    folder,
                    unsaved: false,
                    wanted: false,
                    closing: false,
                    restored: false,
                    newer: None,
                    by_agent: false,
                    error: None,
                    marks: Rc::default(),
                    look: None,
                };
                self.edits.all.insert(key.clone(), o);
            }
            return text;
        };
        let now = now.unwrap_or_else(|| text.clone());
        if o.edit.waiting() {
            // Whether this is from before the save or after it is not known.
            o.newer = Some(f.version.clone().unwrap_or_default());
            return now;
        }
        let Some(version) = version else {
            if o.unsaved {
                o.error = Some("the file is no longer text that can be edited here".into());
                return now;
            }
            self.edits.all.remove(key);
            return text;
        };
        o.error = None;
        let theirs = Base {
            version: Some(version),
            text,
        };
        let shown = match o.edit.arrived(&now, theirs) {
            Arrived::Text(t) => t,
            Arrived::Same | Arrived::Clash => o.edit.clash().map_or(now, |(t, _)| t),
        };
        o.unsaved = o.edit.unsaved(&shown);
        self.edits.news += 1;
        shown
    }

    /// The file of an open tab could not be read. Whether its text stays, with the reason.
    pub(crate) fn edit_unread(&mut self, key: &Key, why: &str) -> bool {
        let Some(o) = self.edits.all.get_mut(key) else {
            return false;
        };
        if !o.unsaved {
            self.edits.all.remove(key);
            return false;
        }
        match why.starts_with("no such path") {
            true => o.edit.gone(),
            false => o.error = Some(why.to_owned()),
        }
        self.edits.news += 1;
        true
    }

    /// A new editor shows the file.
    pub(crate) fn edit_shown(
        &mut self,
        key: &Key,
        editor: &Entity<EditorState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(o) = self.edits.all.get(key) else {
            return;
        };
        let marks = o.marks.clone();
        editor.update(cx, |e, cx| {
            e.create_line_decorations_collection(Rc::new(Tint(marks.clone())), cx);
            e.set_spacer_provider(Some(Rc::new(Tint(marks))), cx);
        });
        let key = key.clone();
        cx.subscribe_at(
            editor,
            window,
            move |app, e, ev: &InputEvent, window, cx| {
                // One that was replaced says nothing about the file.
                if app.edit_box(&key).as_ref() != Some(e) {
                    return;
                }
                match ev {
                    InputEvent::Change => app.edit_typed(&key, cx),
                    InputEvent::Blur => app.save_file(&key, false, window, cx),
                    _ => {}
                }
            },
        )
        .detach();
    }

    fn edit_typed(&mut self, key: &Key, cx: &mut Context<Self>) {
        let Some(o) = self.edits.all.get_mut(key) else {
            return;
        };
        o.restored = false;
        o.wanted = false;
        o.closing = false;
        if !std::mem::replace(&mut o.unsaved, true) {
            cx.notify();
        }
        self.edits.news += 1;
        let its = key.clone();
        let look = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            this.update(cx, |app, cx| app.edit_marks(&its, cx)).ok();
        });
        if let Some(o) = self.edits.all.get_mut(key) {
            o.look = Some(look);
        }
    }

    /// Find again what is changed, and where two versions stand.
    pub(crate) fn edit_marks(&mut self, key: &Key, cx: &mut Context<Self>) {
        let Some(now) = self.edit_text(key, cx) else {
            return;
        };
        let editor = self.edit_box(key);
        let Some(o) = self.edits.all.get_mut(key) else {
            return;
        };
        o.unsaved = o.edit.unsaved(&now);
        let clash = o.edit.clash();
        *o.marks.borrow_mut() = Marks {
            changed: match clash {
                None if o.unsaved => changed(&o.edit.base().text, &now),
                _ => Vec::new(),
            },
            places: clash.map(|(_, places)| places).unwrap_or_default(),
            lines: now.split('\n').count(),
        };
        if let Some(e) = editor {
            e.update(cx, |e, cx| e.refresh_spacers(cx));
        }
        cx.notify();
    }

    /// Ctrl+S.
    pub(crate) fn save_shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(key) = self.shown_file() {
            self.save_file(&key, false, window, cx);
        }
    }

    /// Save the file if there is something to save. `again` makes one that was deleted.
    pub(crate) fn save_file(
        &mut self,
        key: &Key,
        again: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(now) = self.edit_text(key, cx) else {
            return;
        };
        let folder = self.edit_folder(&key.0);
        let live = self.edit_env(&key.0).is_some_and(|e| e.connected());
        let written = !again && self.being_written(key);
        let Some(o) = self.edits.all.get_mut(key) else {
            return;
        };
        if folder.is_some_and(|f| f != o.folder) {
            return self.edit_lost(key, window, cx);
        }
        o.unsaved = o.edit.unsaved(&now);
        if !o.unsaved {
            return self.edit_marks(key, cx);
        }
        if written {
            // `tend_edits` saves it once the agent is done.
            o.wanted = false;
            return cx.notify();
        }
        o.wanted = true;
        o.restored = false;
        let gone = o.edit.base().version.is_none();
        if !live || gone && !again {
            return cx.notify();
        }
        let Some((base, text)) = o.edit.save(&now) else {
            return;
        };
        let req = Request::WriteFile {
            thread_id: key.0.clone(),
            path: key.1.clone(),
            base,
            text,
        };
        let its = key.clone();
        self.request_in_files(req, window, cx, move |app, reply, window, cx| {
            app.file_saved(&its, reply, window, cx)
        });
    }

    fn file_saved(
        &mut self,
        key: &Key,
        reply: Option<Reply>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let working = self.threads.iter().find(|t| t.id == key.0);
        let working = working.is_some_and(|t| t.status == ThreadStatus::Working);
        let Some(o) = self.edits.all.get_mut(key) else {
            return;
        };
        self.edits.news += 1;
        o.error = None;
        let mut saved = false;
        let mut other = None;
        match reply {
            Some(Ok(Response::Written(Written::Saved { version }))) => {
                o.edit.saved(version);
                saved = true;
            }
            Some(Ok(Response::Written(Written::Changed(f)))) => {
                o.edit.failed();
                o.by_agent |= working;
                other = Some(f);
            }
            Some(Ok(Response::Written(Written::Gone))) => o.edit.gone(),
            Some(Err(e)) => {
                o.edit.failed();
                o.error = Some(e);
                o.wanted = false;
            }
            // The connection went: the next one tells what became of it (`edits_live`).
            _ => o.edit.failed(),
        }
        let base = o.edit.base().version.clone();
        let newer = o.newer.take().filter(|v| Some(v) != base.as_ref());
        if let Some(f) = other {
            self.edit_arrived(key, &f, window, cx);
        } else if newer.is_some() {
            self.read_file(key, window, cx);
        }
        if saved {
            self.file_drawn_again(key, window, cx);
        }
        self.edit_marks(key, cx);
        self.edit_go_on(key, window, cx);
    }

    /// The file is now `f` on the server.
    pub(crate) fn edit_arrived(
        &mut self,
        key: &Key,
        f: &FileText,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = self.edit_read(key, f, window, cx);
        match self.edit_box(key) {
            Some(e) => put_text(&e, &text, window, cx),
            None => {
                if let Some(o) = self.edits.all.get_mut(key) {
                    o.text = text;
                }
            }
        }
        self.edit_marks(key, cx);
    }

    /// After an answer: save what the user has left, close the tab, or forget the file.
    pub(crate) fn edit_go_on(&mut self, key: &Key, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.edit_box(key).is_some();
        let Some(o) = self.edits.all.get(key) else {
            return;
        };
        if o.unsaved {
            if o.wanted && o.error.is_none() && o.edit.clash().is_none() {
                self.save_file(key, false, window, cx);
            }
        } else if !shown && !o.edit.waiting() {
            self.edits.all.remove(key);
        } else if o.closing {
            self.close_path(key, window, cx);
        }
    }

    /// The thread works in another folder now, where the path is another file.
    fn edit_lost(&mut self, key: &Key, window: &mut Window, cx: &mut Context<Self>) {
        let lost = self.edits.all.remove(key).is_some_and(|o| o.unsaved);
        self.edits.news += 1;
        if !lost {
            return;
        }
        let why = format!(
            "The thread left the folder of {}: what was not saved there is gone",
            key.1
        );
        self.failed_in(
            Some(bunshn_protocol::MessageTo::Thread(key.0.clone())),
            why,
            window,
            cx,
        );
    }

    /// Close the file's tab if nothing is lost by it, else save first. Whether it can go now.
    pub(crate) fn edit_close(
        &mut self,
        key: &Key,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // The text may be newer than the last look at it.
        let now = self.edit_text(key, cx);
        let Some(o) = self.edits.all.get_mut(key) else {
            return true;
        };
        if let Some(now) = now {
            o.unsaved = o.edit.unsaved(&now);
        }
        if !o.unsaved && !o.edit.waiting() {
            self.edits.all.remove(key);
            return true;
        }
        o.closing = true;
        o.error = None;
        self.save_file(key, false, window, cx);
        let live = self.edit_env(&key.0).is_some_and(|e| e.connected());
        if let Some(o) = self.edits.all.get_mut(key).filter(|_| !live) {
            o.error = Some("there is no connection to its computer".into());
        }
        false
    }

    /// Close a file that was deleted, with the text that is only here.
    fn edit_discard(&mut self, key: &Key, window: &mut Window, cx: &mut Context<Self>) {
        self.edits.all.remove(key);
        self.edits.news += 1;
        self.close_path(key, window, cx);
    }

    /// The tab is not there any more, or not its editor: its text stays if it is not saved.
    pub(crate) fn edit_put_away(&mut self, key: &Key, text: String) {
        let Some(o) = self.edits.all.get_mut(key) else {
            return;
        };
        o.unsaved = o.edit.unsaved(&text);
        o.text = text;
        if !o.unsaved && !o.edit.waiting() {
            self.edits.all.remove(key);
        }
    }

    /// Every second: save what the user left in a way that no editor told of, and keep what is
    /// not saved on this computer's disk.
    pub(crate) fn tend_edits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on = self.in_sight(PanelTab::Files);
        let here = self.shown_file().filter(|_| on);
        let typing = here.filter(|key| {
            let Some(e) = self.edit_box(key) else {
                return false;
            };
            let focus = e.read(cx).focus_handle(cx);
            if self.at_home(PanelTab::Files, window, cx) {
                return focus.is_focused(window);
            }
            // The window that has the editor knows.
            let home = self.window_of(PanelTab::Files, cx);
            let its = home.and_then(|w| w.update(cx, |_, w, _| focus.is_focused(w)).ok());
            its.unwrap_or(false)
        });
        let mut left = Vec::new();
        for (key, o) in &self.edits.all {
            let quiet = o.restored || o.wanted || o.error.is_some() || o.edit.waiting();
            if !o.unsaved || quiet || !self.can_type(key) {
                continue;
            }
            if typing.as_ref() != Some(key) || o.closing {
                left.push(key.clone());
            }
        }
        for key in left {
            self.save_file(&key, false, window, cx);
        }
        if let Some(write) = self.edits_to_write(cx) {
            cx.background_executor()
                .spawn(async move { write() })
                .detach();
        }
    }

    /// Writes the list of what is not saved, if that is another one now.
    pub(crate) fn edits_to_write(&mut self, cx: &App) -> Option<impl FnOnce() + Send + use<>> {
        let store = self.unsent.store.clone()?;
        if self.edits.written == self.edits.news {
            return None;
        }
        let keys = self.edits.all.keys().cloned();
        let list = keys.filter_map(|key| {
            let now = self.edit_text(&key, cx)?;
            let o = self.edits.all.get(&key).filter(|o| o.unsaved)?;
            Some(Edited {
                env: o.env.clone(),
                text: o.edit.typed(&now).to_owned(),
                folder: o.folder.clone(),
                base: o.edit.base().clone(),
                thread: key.0,
                path: key.1,
            })
        });
        let list: Vec<Edited> = list.collect();
        self.edits.written = self.edits.news;
        let version = self.edits.news;
        Some(move || {
            if let Err(e) = store.write_edited(version, &list) {
                eprintln!("files: what is not saved could not be kept: {e}");
            }
        })
    }

    /// Take up what the last run had not saved.
    pub(crate) fn load_edits(&mut self) {
        let list = self.unsent.store.as_ref().map(|s| s.read_edited());
        for e in list.unwrap_or_default() {
            let o = Open {
                edit: Edit::new(e.base),
                text: e.text,
                env: e.env,
                folder: e.folder,
                unsaved: true,
                wanted: false,
                closing: false,
                restored: true,
                newer: None,
                by_agent: false,
                error: None,
                marks: Rc::default(),
                look: None,
            };
            self.edits.all.insert((e.thread, e.path), o);
        }
    }

    /// The server is there again, and its threads are known: go on with what was left unsaved.
    pub(crate) fn edits_live(&mut self, env: &str, window: &mut Window, cx: &mut Context<Self>) {
        let its = |o: &Open| o.env == env;
        let gone = |key: &Key| !self.threads.iter().any(|t| t.id == key.0);
        let all = self.edits.all.iter().filter(|(_, o)| its(o));
        let (gone, left): (Vec<_>, Vec<_>) = all.map(|(k, _)| k.clone()).partition(gone);
        for key in gone {
            self.edits.all.remove(&key);
            self.edits.news += 1;
        }
        for key in left {
            if self.edits.all.get(&key).is_some_and(|o| o.unsaved) {
                self.read_file(&key, window, cx);
            }
        }
    }

    /// The server was removed from the app: what was not saved there goes, also from the disk.
    pub(crate) fn edits_of_env(&mut self, env: &str) {
        self.edits.all.retain(|_, o| o.env != env);
        self.edits.news += 1;
    }

    pub(crate) fn edits_of_gone(&mut self, id: &ThreadId) {
        let before = self.edits.all.len();
        self.edits.all.retain(|(t, _), _| t != id);
        self.edits.news += u64::from(before != self.edits.all.len());
    }

    /// Another client saved the file, or this one did.
    pub(crate) fn file_changed(
        &mut self,
        key: Key,
        version: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shown = self.shown_file().as_ref() == Some(&key);
        match self.edits.all.get_mut(&key) {
            Some(o) if o.edit.waiting() => o.newer = Some(version),
            Some(o) if o.edit.base().version.as_ref() == Some(&version) => {}
            Some(o) => {
                o.by_agent = false;
                if shown || o.unsaved {
                    self.read_file(&key, window, cx);
                }
            }
            None if shown => self.read_file(&key, window, cx),
            None => {}
        }
    }

    /// The thread's agent used a tool or ended its turn, so what the user is typing in may be
    /// another file by now.
    pub(crate) fn agent_acted(
        &mut self,
        id: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut again = Vec::new();
        for (key, o) in self.edits.all.iter_mut().filter(|((t, _), _)| t == id) {
            o.by_agent = true;
            if o.unsaved && !o.edit.waiting() {
                again.push(key.clone());
            }
        }
        for key in again {
            self.read_file(&key, window, cx);
        }
    }

    fn choose(
        &mut self,
        key: &Key,
        n: usize,
        keep: Keep,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(o) = self.edits.all.get_mut(key) else {
            return;
        };
        let whole = o.edit.choose(n, keep);
        let text = whole.clone().or_else(|| Some(o.edit.clash()?.0));
        if let (Some(e), Some(text)) = (self.edit_box(key), text) {
            put_text(&e, &text, window, cx);
        }
        self.edits.news += 1;
        self.edit_marks(key, cx);
        if whole.is_some() {
            self.save_file(key, false, window, cx);
        }
    }

    // ---- what it looks like ----

    /// The name of who wrote the other version, if that was the thread's agent.
    fn other_writer(&self, key: &Key) -> Option<&'static str> {
        self.edits.all.get(key).filter(|o| o.by_agent)?;
        let t = self.threads.iter().find(|t| t.id == key.0)?;
        Some(t.provider.agent())
    }

    /// The bars over both versions, where the user chooses one.
    pub(crate) fn render_clash(
        &self,
        key: &Key,
        editor: &Entity<EditorState>,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let o = self.edits.all.get(key)?;
        let marks = o.marks.borrow();
        if marks.places.is_empty() {
            return None;
        }
        let who = self.other_writer(key);
        let mut all: Vec<(At, AnyElement)> = Vec::new();
        for (n, p) in marks.places.iter().enumerate() {
            let button = |id: &'static str, label: String, keep: Keep| {
                let key = key.clone();
                Button::new((id, n)).label(label).xsmall().on_click(
                    cx.listener(move |app, _, window, cx| app.choose(&key, n, keep, window, cx)),
                )
            };
            let bar = |name: &str, note: &'static str, colour: Hsla| {
                div()
                    .occlude()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .size_full()
                    .px(px(12.))
                    .bg(pal.background)
                    .font_family(theme::sans())
                    .text_size(px(theme::text::SM))
                    .child(div().absolute().inset_0().bg(colour.opacity(0.28)))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name.to_owned()),
                    )
                    .child(div().flex_1().text_color(pal.muted_fg).child(note))
            };
            let other = who.map_or("Keep theirs".into(), |w| format!("Keep {w}'s"));
            let [a, b] = bars(p, marks.lines);
            let mine = bar("You", "not saved", ours(pal));
            let mine = mine.child(button("keep-mine", "Keep mine".into(), Keep::Ours));
            let their = bar(who.unwrap_or("Changed elsewhere"), "", theirs(pal))
                .child(button("keep-both", "Keep both".into(), Keep::Both))
                .child(button("keep-theirs", other, Keep::Theirs));
            all.push((a, mine.into_any_element()));
            all.push((b, their.into_any_element()));
        }
        let editor = editor.clone();
        let laid = move |bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
            let mut seen = Vec::new();
            for (at, mut bar) in all {
                let e = editor.read(cx);
                let line = match at {
                    At::Over(line, _) | At::Under(line) => line,
                };
                let (Some(row), Some(height)) = (e.row_bounds(line), e.line_height()) else {
                    continue;
                };
                let y = match at {
                    At::Over(_, rows) => row.top() - height * rows as f32,
                    At::Under(_) => row.bottom(),
                };
                let room = size(bounds.size.width, height * BAR as f32);
                bar.prepaint_as_root(
                    point(bounds.left(), y),
                    room.map(AvailableSpace::Definite),
                    window,
                    cx,
                );
                seen.push(bar);
            }
            seen
        };
        let bars = canvas(laid, |_, seen, window, cx| {
            for mut bar in seen {
                bar.paint(window, cx);
            }
        });
        Some(bars.absolute().inset_0().into_any_element())
    }

    /// Under the text: why it is not saved, and what can be done.
    pub(crate) fn render_edit_note(
        &self,
        key: &Key,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let o = self.edits.all.get(key)?;
        let places = o.marks.borrow().places.clone();
        let small = |b: Button| b.xsmall();
        let (text, buttons) = if let Some(first) = places.first() {
            let text = match self.other_writer(key) {
                Some(who) => format!("{who} changed a line that you changed"),
                None => "A line that you changed was changed elsewhere".into(),
            };
            let count = match places.len() {
                1 => "1 place".into(),
                n => format!("{n} places"),
            };
            // To the one after the cursor, and from the last to the first.
            let at = self.edit_box(key);
            let at = at.map_or(0, |e| e.read(cx).cursor_position().line as usize);
            let next = places.iter().find(|p| p.line > at).unwrap_or(first);
            let (next, end) = (next.line, next.line + next.ours + next.theirs);
            let go = Button::new("edit-next").ghost().label(count);
            let go = go.on_click(cx.listener(move |app, _, window, cx| {
                // Its end first, so that both versions are in view.
                app.files_goto(end as u32 + 1, 0, window, cx);
                // The frame after the next one is the first that knows where that went.
                cx.on_next_frame(window, move |_, window, cx| {
                    cx.on_next_frame(window, move |app, window, cx| {
                        app.files_goto(next as u32, 0, window, cx)
                    });
                });
            }));
            (text, vec![small(go)])
        } else if o.unsaved && o.edit.base().version.is_none() {
            let (again, close) = (key.clone(), key.clone());
            let again = Button::new("edit-again").label("Save again").on_click(
                cx.listener(move |app, _, window, cx| app.save_file(&again, true, window, cx)),
            );
            let close = Button::new("edit-discard")
                .ghost()
                .label("Close")
                .tooltip("Your text goes too")
                .on_click(
                    cx.listener(move |app, _, window, cx| app.edit_discard(&close, window, cx)),
                );
            (
                "This file was deleted".into(),
                vec![small(close), small(again)],
            )
        } else if let Some(why) = &o.error {
            let key = key.clone();
            let again = Button::new("edit-retry")
                .label("Try again")
                .on_click(cx.listener(move |app, _, window, cx| {
                    if let Some(o) = app.edits.all.get_mut(&key) {
                        o.error = None;
                    }
                    app.save_file(&key, false, window, cx)
                }));
            (format!("Not saved: {why}"), vec![small(again)])
        } else {
            return None;
        };
        Some(
            div()
                .debug_selector(|| "edit-note".into())
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .px(px(12.))
                .py(px(6.))
                .border_t_1()
                .border_color(pal.border)
                .bg(pal.card)
                .text_size(px(theme::text::SM))
                .child(
                    icon("triangle-alert")
                        .with_size(Size::Size(px(theme::glyph::MD)))
                        .text_color(pal.warning_fg),
                )
                .child(div().flex_1().min_w_0().child(text))
                .children(buttons)
                .into_any_element(),
        )
    }

    pub(crate) fn read_only(&self, key: &Key) -> bool {
        !self.can_type(key)
    }
}

#[cfg(test)]
mod tests {
    use bunshn_client::edit::{Keep, Place};
    use bunshn_protocol::{FileText, Request, Response, Written};
    use gpui_kit::component::input::RopeExt as _;
    use gpui_kit::{AppContext as _, Entity, VisualTestContext};

    use super::{At, Key, bars};
    use crate::{
        BunshnApp, drawn,
        net::{Cmd, NetEvent, Status},
    };

    /// The server's side: one file, whose text is its version too.
    struct Disk {
        asked: async_channel::Receiver<Cmd>,
        text: Option<String>,
        /// What was written, and on which version.
        saves: Vec<(Option<String>, String)>,
        fails: bool,
    }

    impl Disk {
        fn file(&self, path: String) -> Option<FileText> {
            let text = self.text.clone()?;
            Some(FileText {
                path,
                size: text.len() as u64,
                truncated: false,
                version: Some(text.clone()),
                text: Some(text),
            })
        }

        fn serve(&mut self, cx: &mut VisualTestContext) {
            cx.run_until_parked();
            while let Ok(cmd) = self.asked.try_recv() {
                let answer = match cmd.req {
                    Request::ListDir { .. } => Ok(Response::Dir(Vec::new())),
                    Request::ReadFile { path, .. } => match self.file(path) {
                        Some(f) => Ok(Response::File(f)),
                        None => Err("no such path: a.rs".to_owned()),
                    },
                    Request::WriteFile { .. } if self.fails => Err("the disk is full".to_owned()),
                    Request::WriteFile {
                        path, base, text, ..
                    } => {
                        self.saves.push((base.clone(), text.clone()));
                        let now = match self.file(path) {
                            Some(f) if f.version != base => Written::Changed(f),
                            None if base.is_some() => Written::Gone,
                            _ => {
                                self.text = Some(text.clone());
                                Written::Saved { version: text }
                            }
                        };
                        Ok(Response::Written(now))
                    }
                    _ => continue,
                };
                let _ = cmd.reply.try_send(answer);
                cx.run_until_parked();
            }
        }
    }

    fn start<'a>(
        text: &str,
        cx: &'a mut gpui_kit::TestAppContext,
    ) -> (Entity<BunshnApp>, Disk, Key, &'a mut VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(&Default::default(), cx);
        });
        let (net, _) = async_channel::unbounded();
        let mut made = None;
        // With a `Root`, which holds the notifications.
        let (_, cx) = cx.add_window_view(|window, cx| {
            let dir = std::env::temp_dir().join("bunshn-no-such-folder");
            let app = cx.new(|cx| BunshnApp::new(net, dir, Default::default(), window, cx));
            made = Some(app.clone());
            gpui_kit::component::Root::new(app, window, cx)
        });
        let app = made.unwrap();
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(1400.), gpui_kit::px(900.)));
        cx.update(|window, _| window.activate_window());
        let (cmds, asked) = async_channel::unbounded();
        app.update_in(cx, |app, window, cx| {
            app.settings.unread = Some("a test".into());
            app.settings_err_shown.set(true);
            app.envs[0].cmds = cmds;
            app.envs[0].status = Status::Connected;
            app.projects = vec![drawn::project("p", "t1")];
            app.threads = vec![drawn::working(1), drawn::working(2)].into();
            app.selected = Some(app.threads[0].id.clone());
            app.open_file_at("a.rs".into(), 0, 0, window, cx);
        });
        let mut disk = Disk {
            asked,
            text: Some(text.to_owned()),
            saves: Vec::new(),
            fails: false,
        };
        disk.serve(cx);
        let id = app.read_with(cx, |app, _| app.threads[0].id.clone());
        (app, disk, (id, "a.rs".into()), cx)
    }

    /// Type `text` at the start of line `line`.
    fn typed(
        app: &Entity<BunshnApp>,
        key: &Key,
        line: u32,
        text: &str,
        cx: &mut VisualTestContext,
    ) {
        app.update_in(cx, |app, window, cx| {
            let e = app.edit_box(key).unwrap();
            e.update(cx, |e, cx| {
                e.focus(window, cx);
                let at = gpui_kit::component::input::Position::new(line, 0);
                let at = e.text().position_to_offset(&at);
                e.set_selected_range(at..at, cx);
                e.insert(text.to_owned(), window, cx);
            });
        });
        // Who has the focus counts from the next picture on.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    }

    fn leave(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) {
        app.update_in(cx, |app, window, cx| {
            app.input.update(cx, |i, cx| i.focus(window, cx))
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    }

    fn seen(app: &Entity<BunshnApp>, key: &Key, cx: &mut VisualTestContext) -> (String, bool) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        app.read_with(cx, |app, cx| {
            let text = app.edit_text(key, cx).unwrap_or_default();
            (text, app.unsaved(&key.0, &key.1))
        })
    }

    #[gpui_kit::test]
    fn leaving_the_editor_saves_and_nothing_else_does(cx: &mut gpui_kit::TestAppContext) {
        let (app, mut disk, key, cx) = start("a\nb\n", cx);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        typed(&app, &key, 1, "x", cx);
        assert_eq!(seen(&app, &key, cx), ("a\nxb\n".into(), true));
        app.update_in(cx, |app, window, cx| app.tend_edits(window, cx));
        disk.serve(cx);
        assert_eq!(disk.saves, []);
        leave(&app, cx);
        disk.serve(cx);
        let first = (Some("a\nb\n".to_owned()), "a\nxb\n".to_owned());
        assert_eq!(disk.saves, [first]);
        assert_eq!(seen(&app, &key, cx), ("a\nxb\n".into(), false));

        // Ctrl+S, and a second time with nothing to save.
        typed(&app, &key, 0, "y", cx);
        for _ in 0..2 {
            app.update_in(cx, |app, window, cx| app.save_shown(window, cx));
            disk.serve(cx);
        }
        assert_eq!(disk.saves.len(), 2);
        assert_eq!(disk.text.as_deref(), Some("ya\nxb\n"));

        // Not saved: the dot stays, with the reason, and it is not tried again by itself.
        disk.fails = true;
        typed(&app, &key, 0, "z", cx);
        leave(&app, cx);
        disk.serve(cx);
        app.update_in(cx, |app, window, cx| app.tend_edits(window, cx));
        disk.serve(cx);
        assert_eq!(seen(&app, &key, cx), ("zya\nxb\n".into(), true));
        assert!(cx.debug_bounds("edit-note").is_some());
        // Closing its tab cannot save it either, so it stays.
        app.update_in(cx, |app, window, cx| app.close_path(&key, window, cx));
        disk.serve(cx);
        assert_eq!(seen(&app, &key, cx), ("zya\nxb\n".into(), true));
        disk.fails = false;
        app.update_in(cx, |app, window, cx| app.close_path(&key, window, cx));
        disk.serve(cx);
        assert_eq!(disk.text.as_deref(), Some("zya\nxb\n"));
        app.read_with(cx, |app, _| {
            assert!(app.shown_file().is_none() && app.edits.all.is_empty());
        });
    }

    #[gpui_kit::test]
    fn what_an_agent_wrote_meanwhile_is_kept(cx: &mut gpui_kit::TestAppContext) {
        let (app, mut disk, key, cx) = start("a\nb\nc\nd\n", cx);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        // On another line: both, without a question.
        typed(&app, &key, 3, "me ", cx);
        disk.text = Some("agent\na\nb\nc\nd\n".into());
        leave(&app, cx);
        disk.serve(cx);
        assert_eq!(disk.text.as_deref(), Some("agent\na\nb\nc\nme d\n"));
        assert_eq!(disk.saves.len(), 2);
        assert!(!seen(&app, &key, cx).1);

        // On the same line: both stand there, and nothing is written until the user has chosen.
        typed(&app, &key, 1, "me ", cx);
        disk.text = Some("agent\nit a\nb\nc\nme d\n".into());
        app.update_in(cx, |app, window, cx| app.agent_acted(&key.0, window, cx));
        disk.serve(cx);
        let both = "agent\nme a\nit a\nb\nc\nme d\n";
        assert_eq!(seen(&app, &key, cx), (both.into(), true));
        leave(&app, cx);
        app.update_in(cx, |app, window, cx| {
            app.tend_edits(window, cx);
            app.save_shown(window, cx);
            app.close_path(&key, window, cx);
        });
        disk.serve(cx);
        assert_eq!(disk.saves.len(), 2);
        assert_eq!(seen(&app, &key, cx).0, both);
        app.read_with(cx, |app, _| assert!(app.read_only(&key)));
        assert!(cx.debug_bounds("edit-note").is_some());
        app.update_in(cx, |app, window, cx| {
            app.choose(&key, 0, Keep::Both, window, cx)
        });
        disk.serve(cx);
        assert_eq!(disk.text.as_deref(), Some(both));
        assert_eq!(disk.saves.len(), 3);
        // That was all the closed tab waited for.
        assert!(app.read_with(cx, |app, _| app.shown_file().is_none()));
        app.update_in(cx, |app, window, cx| {
            app.open_file_at("a.rs".into(), 0, 0, window, cx)
        });
        disk.serve(cx);
        assert_eq!(seen(&app, &key, cx), (both.into(), false));

        // Without text of the user's own, the file just shows what it is now.
        disk.text = Some("new\n".into());
        app.update_in(cx, |app, window, cx| {
            app.file_changed(key.clone(), "new\n".into(), window, cx)
        });
        disk.serve(cx);
        assert_eq!(seen(&app, &key, cx), ("new\n".into(), false));

        // Deleted: it is not made again unless the user says so.
        typed(&app, &key, 0, "my ", cx);
        disk.text = None;
        leave(&app, cx);
        disk.serve(cx);
        app.update_in(cx, |app, window, cx| app.save_shown(window, cx));
        disk.serve(cx);
        assert_eq!(disk.text, None);
        assert_eq!(seen(&app, &key, cx), ("my new\n".into(), true));
        app.update_in(cx, |app, window, cx| app.save_file(&key, true, window, cx));
        disk.serve(cx);
        assert_eq!(disk.text.as_deref(), Some("my new\n"));
        assert!(!seen(&app, &key, cx).1);
    }

    #[gpui_kit::test]
    fn unsaved_text_outlives_the_thread_on_screen_and_the_connection(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (app, mut disk, key, cx) = start("a\nb\n", cx);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let select = |n: usize, cx: &mut VisualTestContext| {
            app.update_in(cx, |app, window, cx| {
                app.selected = Some(app.threads[n].id.clone());
                app.files_sync(window, cx);
            });
        };
        app.update(cx, |app, _| {
            app.envs[0].status = Status::Connecting;
        });
        typed(&app, &key, 0, "me ", cx);
        select(1, cx);
        assert_eq!(seen(&app, &key, cx), ("me a\nb\n".into(), true));
        assert!(app.read_with(cx, |app, _| app.shown_file().is_none()));
        // Back: the tab has it, on top of what the file is by now.
        disk.text = Some("a\nb\nc\n".into());
        select(0, cx);
        disk.serve(cx);
        assert_eq!(seen(&app, &key, cx), ("me a\nb\nc\n".into(), true));
        assert_eq!(disk.text.as_deref(), Some("a\nb\nc\n"));
        // The connection is there again after a break too short for a new snapshot, and the user
        // had left the file.
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.apply(env, NetEvent::Status(Status::Connected), window, cx);
        });
        disk.serve(cx);
        assert_eq!(disk.text.as_deref(), Some("me a\nb\nc\n"));
        assert!(!seen(&app, &key, cx).1);

        // In another folder, the path is another file: the text does not go there.
        app.update(cx, |app, _| {
            app.envs[0].status = Status::Connecting;
        });
        typed(&app, &key, 0, "more ", cx);
        app.update_in(cx, |app, window, cx| {
            app.envs[0].status = Status::Connected;
            app.threads[0].workspace = bunshn_protocol::Workspace::Worktree {
                path: "/other".into(),
                branch: "b".into(),
            };
            app.save_shown(window, cx);
        });
        disk.serve(cx);
        assert_eq!(disk.text.as_deref(), Some("me a\nb\nc\n"));
        // Whether it was said since the last look.
        let told = |cx: &mut VisualTestContext| {
            app.update(cx, |app, _| {
                !std::mem::take(&mut app.faults.lines).is_empty()
            })
        };
        assert!(told(cx));

        // The same when the file is only read again there. Without text to lose, nothing is said.
        let move_to = |path: &str, cx: &mut VisualTestContext| {
            app.update_in(cx, |app, window, cx| {
                app.threads[0].workspace = bunshn_protocol::Workspace::Worktree {
                    path: path.into(),
                    branch: "b".into(),
                };
                app.read_file(&key, window, cx);
            });
        };
        move_to("/other", cx);
        disk.serve(cx);
        typed(&app, &key, 0, "more ", cx);
        disk.text = Some("theirs\n".into());
        move_to("/third", cx);
        disk.serve(cx);
        assert_eq!(seen(&app, &key, cx), ("theirs\n".into(), false));
        assert!(told(cx));
        move_to("/fourth", cx);
        disk.serve(cx);
        assert!(!told(cx));
    }

    #[gpui_kit::test]
    fn what_was_unsaved_on_a_removed_server_goes_from_the_disk(cx: &mut gpui_kit::TestAppContext) {
        let (app, _, key, cx) = start("a\n", cx);
        let data = std::env::temp_dir().join(format!("bunshn-edits-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let store = bunshn_client::here::Store::open(&data).store.unwrap();
        app.update(cx, |app, _| app.unsent.store = Some(store.into()));
        // As it is taken up from the last run: one there, and one on this computer.
        let kept = |env: &str| bunshn_client::here::Edited {
            env: env.into(),
            thread: key.0.clone(),
            path: format!("{env}.rs"),
            folder: "/p".into(),
            base: bunshn_client::edit::Base {
                version: Some("v".into()),
                text: String::new(),
            },
            text: "mine\n".into(),
        };
        let both = [kept("box"), kept("local")];
        app.update_in(cx, |app, window, cx| {
            let store = app.unsent.store.clone().unwrap();
            store.write_edited(1, &both).unwrap();
            app.load_edits();
            app.edits.news = 1;
            app.remove_environment("box", window, cx);
            app.edits_to_write(cx).unwrap()();
            assert_eq!(store.read_edited(), [kept("local")]);
            app.unsent.store = None;
        });
        cx.run_until_parked();
        let _ = std::fs::remove_dir_all(&data);
    }

    #[core::prelude::v1::test]
    fn the_bars_stand_where_the_versions_do() {
        let place = |line, ours, theirs| Place { line, ours, theirs };
        assert_eq!(bars(&place(3, 1, 2), 9), [At::Over(3, 2), At::Over(4, 2)]);
        assert_eq!(bars(&place(3, 0, 2), 9), [At::Over(3, 4), At::Over(3, 2)]);
        assert_eq!(bars(&place(3, 1, 0), 4), [At::Over(3, 2), At::Under(3)]);
    }
}
