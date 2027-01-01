//! Composer completions: `/` commands at the start of the prompt, `$` skills and `@` agents
//! anywhere, from the harness's own lists (`Request::ListCommands`, per project and harness), and
//! `@` files of the thread's workspace (`Request::FindFiles`).
//! Up/Down move, Enter or Tab insert, Esc closes; a click inserts too.

use bunshn_client::complete::{MAX, matches, word_at};
use bunshn_protocol::{CommandInfo, CommandKind, MessageTo, Request, Response};
use gpui_kit::component::{
    Sizable as _, Size,
    input::{Enter, Escape, IndentInline, MoveDown, MoveUp},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::msgbox::Seat;
use crate::{BunshnApp, sidebar::icon};

/// The word being completed: byte range in the prompt, its sigil and what follows it.
#[derive(Clone, PartialEq)]
pub struct Complete {
    pub start: usize,
    pub end: usize,
    pub sigil: char,
    pub query: String,
    pub sel: usize,
}

/// The server's answer for the files of a message box.
pub struct Found {
    to: MessageTo,
    query: String,
    paths: Vec<String>,
}

/// A row of the popup.
#[derive(Debug, PartialEq)]
struct Hit {
    glyph: &'static str,
    /// What goes into the prompt.
    text: String,
    label: String,
    about: Option<String>,
}

impl Hit {
    fn command(c: &CommandInfo) -> Self {
        Hit {
            glyph: match c.kind {
                CommandKind::Command => "terminal",
                CommandKind::Skill => "sparkles",
                CommandKind::Agent => "bot",
            },
            text: format!("{} ", c.text),
            label: c.text.clone(),
            about: c.description.clone(),
        }
    }

    /// A folder stays open to complete further.
    fn path(path: &str) -> Self {
        let folder = path.ends_with('/');
        let text = match path.contains(char::is_whitespace) {
            true => format!("@\"{path}\" "),
            false if folder => format!("@{path}"),
            false => format!("@{path} "),
        };
        Hit {
            glyph: if folder { "folder" } else { "file" },
            text,
            label: path.to_owned(),
            about: None,
        }
    }
}

impl Found {
    /// The files for `query`; for a word that went on since, the ones that still fit.
    fn hits(&self, query: &str) -> impl Iterator<Item = Hit> {
        let exact = self.query == query;
        let q = query.to_lowercase();
        let fits = move |p: &&String| exact || p.to_lowercase().contains(&q);
        self.paths.iter().filter(fits).map(|p| Hit::path(p))
    }
}

impl Complete {
    /// The prompt still has the word where it was typed: sending, or opening another thread,
    /// changes the prompt without a key press.
    fn fits(&self, prompt: &str) -> bool {
        let word = prompt.get(self.start..self.end);
        word.and_then(|w| w.strip_prefix(self.sigil)) == Some(&self.query)
    }
}

fn cache_key(app: &BunshnApp, seat: &Seat) -> Option<(bunshn_protocol::ProjectId, &'static str)> {
    let v = app.cview_of(seat)?;
    Some((v.project_id, crate::providers::key(v.provider)))
}

impl BunshnApp {
    fn complete_items(&self, seat: &Seat, cx: &App) -> Option<(Vec<Hit>, bool)> {
        let b = self.msg_box(seat)?;
        let prompt = b.input.read(cx).value();
        let c = b.complete.as_ref().filter(|c| c.fits(&prompt))?;
        let key = cache_key(self, seat)?;
        let list = self.cmds.get(&key);
        let loading = list.is_none() && self.cmds_loading.contains(&key);
        let list = matches(list.map_or(&[], |l| l), c.sigil, &c.query);
        let mut hits: Vec<Hit> = list.into_iter().map(Hit::command).collect();
        if self.can_ask_aside(seat) {
            // Ours, whatever the harness has by that name.
            let btw = crate::flow::btw();
            hits.retain(|h| h.text != btw.text);
            let own = matches(std::slice::from_ref(btw), c.sigil, &c.query);
            hits.splice(0..0, own.into_iter().map(Hit::command));
        }
        // The goal is the main box's alone.
        if *seat == Seat::Main && self.can_have_goal() {
            let goal = crate::goal::command();
            hits.retain(|h| h.label != goal.text);
            let own = matches(std::slice::from_ref(goal), c.sigil, &c.query);
            hits.splice(0..0, own.into_iter().map(Hit::command));
        }
        // Ours too, where there is a thread to settle.
        if self.seat_thread(seat).is_some() {
            let settle = crate::settle::command();
            hits.retain(|h| h.text != settle.text);
            let own = matches(std::slice::from_ref(settle), c.sigil, &c.query);
            hits.splice(0..0, own.into_iter().map(Hit::command));
        }
        if c.sigil == '@'
            && let Some(found) = &b.found
            && self.seat_to(seat).as_ref() == Some(&found.to)
        {
            hits.extend(found.hits(&c.query));
            hits.truncate(MAX);
        }
        Some((hits, loading))
    }

    /// The prompt changed: open, update or close the popup, fetching the list on first use.
    pub(crate) fn complete_typed(&mut self, seat: &Seat, cx: &mut Context<Self>) {
        let Some(b) = self.msg_box(seat) else {
            return;
        };
        let (text, cursor) = {
            let i = b.input.read(cx);
            (i.value().to_string(), i.cursor())
        };
        let next = word_at(&text, cursor).map(|(start, sigil, q)| Complete {
            start,
            end: cursor,
            sigil,
            query: q.to_owned(),
            sel: 0,
        });
        let same_word = matches!((&b.complete, &next),
            (Some(a), Some(b)) if (a.start, a.sigil, &a.query) == (b.start, b.sigil, &b.query));
        // Opening the popup re-asks (the server answers from its cache and refreshes old lists).
        let opened = b.complete.is_none() && next.is_some();
        let open = if same_word {
            b.complete.is_some()
        } else {
            next.is_some()
        };
        if !same_word {
            if let Some(b) = self.msg_box_mut(seat) {
                b.complete = next;
            }
            self.find_files(seat, cx);
            cx.notify();
        }
        if open {
            self.fetch_commands(seat, opened, cx);
        }
    }

    /// Ask for the files that fit the `@` word.
    fn find_files(&mut self, seat: &Seat, cx: &mut Context<Self>) {
        let word = self.msg_box(seat).and_then(|b| b.complete.as_ref());
        let word = word.filter(|c| c.sigil == '@');
        let (Some(c), Some(to)) = (word, self.seat_to(seat)) else {
            return;
        };
        let query = c.query.clone();
        let req = Request::FindFiles {
            to: to.clone(),
            query: query.clone(),
            limit: MAX as u32,
        };
        let seat = seat.clone();
        self.request(req, cx, move |app, reply, cx| {
            let Some(b) = app.msg_box_mut(&seat) else {
                return;
            };
            // Another key was pressed since: its own answer comes.
            let now = b.complete.as_ref().filter(|c| c.query == query);
            if let (Some(_), Some(Ok(Response::Paths(paths)))) = (now, reply) {
                b.found = Some(Found { to, query, paths });
                if let Some(c) = &mut b.complete {
                    c.sel = 0;
                }
                cx.notify();
            }
        });
    }

    /// Ask for the view's list unless it is known (or `refresh`) or already asked for.
    pub(crate) fn fetch_commands(&mut self, seat: &Seat, refresh: bool, cx: &mut Context<Self>) {
        let Some(key) = cache_key(self, seat) else {
            return;
        };
        let Some(v) = self.cview_of(seat) else {
            return;
        };
        if (!refresh && self.cmds.contains_key(&key))
            || self.cmds_loading.contains(&key)
            || !self.connected()
        {
            return;
        }
        self.cmds_loading.insert(key.clone());
        let req = Request::ListCommands {
            project_id: v.project_id,
            provider: v.provider,
        };
        self.request(req, cx, move |app, reply, cx| {
            app.cmds_loading.remove(&key);
            match reply {
                Some(Ok(Response::Commands(l))) => {
                    app.cmds.insert(key, l);
                }
                // A failed first listing is kept empty so the popup does not ask on every key;
                // a failed refresh keeps the list it had.
                _ => {
                    app.cmds.entry(key).or_default();
                }
            }
            cx.notify();
        });
    }

    /// Replace the word with the picked item.
    fn complete_accept(
        &mut self,
        seat: &Seat,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(text) = self
            .complete_items(seat, cx)
            .and_then(|(l, _)| l.get(index).map(|i| i.text.clone()))
        else {
            return;
        };
        let Some(b) = self.msg_box_mut(seat) else {
            return;
        };
        let Some(c) = b.complete.take() else {
            return;
        };
        let input = b.input.clone();
        input.update(cx, |i, cx| {
            let value = i.value().to_string();
            let utf16 = |b: usize| value[..b].encode_utf16().count();
            let range = utf16(c.start)..utf16(c.end);
            i.replace_text_in_range(Some(range), &text, window, cx);
        });
        if let Some(b) = self.msg_box_mut(seat) {
            b.complete = None;
        }
        cx.notify();
    }

    /// Popup keys; anything else goes on to the textarea.
    fn complete_key(&mut self, seat: &Seat, key: Key, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.complete_items(seat, cx).map_or(0, |(l, _)| l.len());
        let word = self.msg_box_mut(seat).and_then(|b| b.complete.as_mut());
        let Some(c) = word.filter(|_| n > 0) else {
            // Without a popup, the arrows bring back what was sent before.
            let sent = match key {
                Key::Up => self.recall(seat, true, window, cx),
                Key::Down => self.recall(seat, false, window, cx),
                _ => false,
            };
            if sent {
                cx.stop_propagation();
            }
            return;
        };
        match key {
            Key::Up => c.sel = (c.sel + n - 1) % n,
            Key::Down => c.sel = (c.sel + 1) % n,
            Key::Close => {
                if let Some(b) = self.msg_box_mut(seat) {
                    b.complete = None;
                }
            }
            Key::Accept => {
                let sel = c.sel;
                self.complete_accept(seat, sel, window, cx);
            }
        }
        if let Some(b) = self.msg_box(seat)
            && let Some(c) = &b.complete
        {
            b.complete_scroll.scroll_to_item(c.sel);
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Wrap the textarea so the popup sees its keys first.
    pub(crate) fn complete_keys(&self, seat: &Seat, el: Div, cx: &mut Context<Self>) -> Div {
        let key = |key: Key| {
            let seat = seat.clone();
            move |a: &mut Self, w: &mut Window, cx: &mut Context<Self>| {
                a.complete_key(&seat, key, w, cx)
            }
        };
        let (up, down, close, accept, enter) = (
            key(Key::Up),
            key(Key::Down),
            key(Key::Close),
            key(Key::Accept),
            key(Key::Accept),
        );
        // A suggested prompt is the main box's alone.
        let main = *seat == Seat::Main;
        el.capture_action(cx.listener(move |a, _: &MoveUp, w, cx| up(a, w, cx)))
            .capture_action(cx.listener(move |a, _: &MoveDown, w, cx| down(a, w, cx)))
            .capture_action(cx.listener(move |a, _: &Escape, w, cx| {
                match main && a.suggestion_key(false, w, cx) {
                    true => cx.stop_propagation(),
                    false => close(a, w, cx),
                }
            }))
            .capture_action(cx.listener(move |a, _: &IndentInline, w, cx| {
                match main && a.suggestion_key(true, w, cx) {
                    true => cx.stop_propagation(),
                    false => accept(a, w, cx),
                }
            }))
            .capture_action(cx.listener(move |a, e: &Enter, w, cx| {
                if !e.shift && !e.secondary {
                    enter(a, w, cx)
                }
            }))
    }

    /// The popup above the composer card, if a word is being completed.
    pub(crate) fn render_complete(
        &self,
        seat: &Seat,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (items, loading) = self.complete_items(seat, cx)?;
        let b = self.msg_box(seat)?;
        let sel = b.complete.as_ref()?.sel;
        if items.is_empty() && !loading {
            return None;
        }
        let pal = crate::theme::palette(cx);
        let row = |i: usize, c: &Hit| {
            let seat = seat.clone();
            div()
                .id(i)
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(10.))
                .py(px(5.))
                .rounded(px(6.))
                .when(i == sel, |d| d.bg(pal.accent))
                .hover(|s| s.bg(pal.accent.opacity(0.6)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |a, _, w, cx| {
                        cx.stop_propagation();
                        a.complete_accept(&seat, i, w, cx);
                    }),
                )
                .child(
                    icon(c.glyph)
                        .with_size(Size::Size(px(crate::theme::glyph::MD)))
                        .text_color(pal.muted_fg),
                )
                .child(match c.glyph {
                    "file" | "folder" => div().min_w_0().truncate().child(c.label.clone()),
                    _ => div().flex_none().child(c.label.clone()),
                })
                .when_some(c.about.clone(), |d, desc| {
                    d.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(pal.muted_fg)
                            .child(desc),
                    )
                })
        };
        let body = if items.is_empty() {
            div()
                .px(px(10.))
                .py(px(5.))
                .text_color(pal.muted_fg)
                .child("Loading…")
                .into_any_element()
        } else {
            div()
                .id("complete-list")
                .max_h(px(280.))
                .overflow_y_scroll()
                .track_scroll(&b.complete_scroll)
                .children(items.iter().enumerate().map(|(i, c)| row(i, c)))
                .into_any_element()
        };
        Some(
            div()
                .absolute()
                .bottom_full()
                .left_0()
                .right_0()
                .mb(px(6.))
                .p(px(4.))
                .rounded(px(10.))
                .bg(pal.card)
                .border_1()
                .border_color(pal.border)
                .shadow_md()
                .text_size(px(crate::theme::text::SM))
                .child(body)
                .into_any_element(),
        )
    }
}

#[derive(Clone, Copy)]
enum Key {
    Up,
    Down,
    Accept,
    Close,
}

#[cfg(test)]
mod tests {
    use super::{Complete, Found, Hit};
    use bunshn_protocol::{MessageTo, ThreadId};

    #[test]
    fn a_word_that_is_gone_completes_nothing() {
        let c = Complete {
            start: 4,
            end: 7,
            sigil: '@',
            query: "ex".into(),
            sel: 0,
        };
        assert!(c.fits("ask @ex") && c.fits("ask @ex to look"));
        // Sent, or another thread's text, also where the old place is inside a character.
        for prompt in [
            "",
            "ask",
            "ask $ex",
            "ask them",
            "ab\u{e9}\u{e9}\u{e9}\u{e9}",
        ] {
            assert!(!c.fits(prompt), "{prompt}");
        }
    }

    #[test]
    fn files_go_in_as_paths() {
        let text = |p| Hit::path(p).text;
        assert_eq!(text("src/a.rs"), "@src/a.rs ");
        assert_eq!(text("src/"), "@src/");
        assert_eq!(text("my notes.md"), "@\"my notes.md\" ");
        // Until the answer for the longer word is there, only what still fits is offered.
        let found = Found {
            to: MessageTo::Thread(ThreadId("t".into())),
            query: "c".into(),
            paths: vec!["Cargo.toml".into(), "src/code.rs".into()],
        };
        let labels = |q: &str| -> Vec<String> { found.hits(q).map(|h| h.label).collect() };
        assert_eq!(labels("c"), ["Cargo.toml", "src/code.rs"]);
        assert_eq!(labels("ca"), ["Cargo.toml"]);
    }
}
