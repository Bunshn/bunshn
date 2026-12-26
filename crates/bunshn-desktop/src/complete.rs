//! Composer completions: `/` commands at the start of the prompt, `$` skills and `@` agents
//! anywhere, from the harness's own lists (`Request::ListCommands`, per project and harness), and
//! `@` files of the thread's workspace (`Request::FindFiles`).
//! Up/Down move, Enter or Tab insert, Esc closes; a click inserts too.

use bunshn_protocol::{CommandInfo, CommandKind, MessageTo, Request, Response};
use gpui_kit::component::{
    Sizable as _, Size,
    input::{Enter, Escape, IndentInline, MoveDown, MoveUp},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{BunshnApp, sidebar::icon};

const MAX: usize = 50;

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

/// The `/`, `$` or `@` word ending at `cursor` (a byte offset), if one is being typed. `/` only
/// counts as the first word of the prompt.
pub fn word_at(text: &str, cursor: usize) -> Option<(usize, char, &str)> {
    let before = text.get(..cursor)?;
    let start = before
        .char_indices()
        .rfind(|(_, c)| c.is_whitespace())
        .map_or(0, |(i, c)| i + c.len_utf8());
    let word = &before[start..];
    let sigil = word.chars().next()?;
    match sigil {
        '/' if before[..start].trim().is_empty() => {}
        '$' | '@' => {}
        _ => return None,
    }
    Some((start, sigil, &word[1..]))
}

/// Items with this sigil matching `query`: name prefix first, then anywhere, case-insensitive.
pub fn matches<'a>(list: &'a [CommandInfo], sigil: char, query: &str) -> Vec<&'a CommandInfo> {
    let q = query.to_lowercase();
    let mut hits: Vec<(u8, &CommandInfo)> = list
        .iter()
        .filter(|c| c.text.starts_with(sigil))
        .filter_map(|c| {
            let (name, text) = (c.name.to_lowercase(), c.text[1..].to_lowercase());
            if name.starts_with(&q) || text.starts_with(&q) {
                Some((0, c))
            } else if name.contains(&q) {
                Some((1, c))
            } else {
                None
            }
        })
        .collect();
    hits.sort_by_key(|(rank, _)| *rank);
    hits.into_iter().take(MAX).map(|(_, c)| c).collect()
}

fn cache_key(app: &BunshnApp) -> Option<(bunshn_protocol::ProjectId, &'static str)> {
    let v = app.cview()?;
    Some((v.project_id, crate::providers::key(v.provider)))
}

impl BunshnApp {
    fn complete_items(&self, cx: &App) -> Option<(Vec<Hit>, bool)> {
        let prompt = self.input.read(cx).value();
        let c = self.complete.as_ref().filter(|c| c.fits(&prompt))?;
        let key = cache_key(self)?;
        let list = self.cmds.get(&key);
        let loading = list.is_none() && self.cmds_loading.contains(&key);
        let list = matches(list.map_or(&[], |l| l), c.sigil, &c.query);
        let mut hits: Vec<Hit> = list.into_iter().map(Hit::command).collect();
        if self.can_ask_aside() {
            // Ours, whatever the harness has by that name.
            let btw = crate::flow::btw();
            hits.retain(|h| h.text != btw.text);
            let own = matches(std::slice::from_ref(btw), c.sigil, &c.query);
            hits.splice(0..0, own.into_iter().map(Hit::command));
        }
        if c.sigil == '@'
            && let Some(found) = &self.found
            && self.unsent.to.as_ref() == Some(&found.to)
        {
            hits.extend(found.hits(&c.query));
            hits.truncate(MAX);
        }
        Some((hits, loading))
    }

    /// The prompt changed: open, update or close the popup, fetching the list on first use.
    pub(crate) fn complete_typed(&mut self, cx: &mut Context<Self>) {
        let (text, cursor) = {
            let i = self.input.read(cx);
            (i.value().to_string(), i.cursor())
        };
        let next = word_at(&text, cursor).map(|(start, sigil, q)| Complete {
            start,
            end: cursor,
            sigil,
            query: q.to_owned(),
            sel: 0,
        });
        let same_word = matches!((&self.complete, &next),
            (Some(a), Some(b)) if (a.start, a.sigil, &a.query) == (b.start, b.sigil, &b.query));
        // Opening the popup re-asks (the server answers from its cache and refreshes old lists).
        let opened = self.complete.is_none() && next.is_some();
        if !same_word {
            self.complete = next;
            self.find_files(cx);
            cx.notify();
        }
        if self.complete.is_some() {
            self.fetch_commands(opened, cx);
        }
    }

    /// Ask for the files that fit the `@` word.
    fn find_files(&mut self, cx: &mut Context<Self>) {
        let word = self.complete.as_ref().filter(|c| c.sigil == '@');
        let (Some(c), Some(to)) = (word, self.unsent.to.clone()) else {
            return;
        };
        let query = c.query.clone();
        let req = Request::FindFiles {
            to: to.clone(),
            query: query.clone(),
            limit: MAX as u32,
        };
        self.request(req, cx, move |app, reply, cx| {
            // Another key was pressed since: its own answer comes.
            let now = app.complete.as_ref().filter(|c| c.query == query);
            if let (Some(_), Some(Ok(Response::Paths(paths)))) = (now, reply) {
                app.found = Some(Found { to, query, paths });
                if let Some(c) = &mut app.complete {
                    c.sel = 0;
                }
                cx.notify();
            }
        });
    }

    /// Ask for the view's list unless it is known (or `refresh`) or already asked for.
    pub(crate) fn fetch_commands(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let Some(key) = cache_key(self) else {
            return;
        };
        let Some(v) = self.cview() else {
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
    fn complete_accept(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self
            .complete_items(cx)
            .and_then(|(l, _)| l.get(index).map(|i| i.text.clone()))
        else {
            return;
        };
        let Some(c) = self.complete.take() else {
            return;
        };
        self.input.update(cx, |i, cx| {
            let value = i.value().to_string();
            let utf16 = |b: usize| value[..b].encode_utf16().count();
            let range = utf16(c.start)..utf16(c.end);
            i.replace_text_in_range(Some(range), &text, window, cx);
        });
        self.complete = None;
        cx.notify();
    }

    /// Popup keys; anything else goes on to the textarea.
    fn complete_key(&mut self, key: Key, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.complete_items(cx).map_or(0, |(l, _)| l.len());
        let Some(c) = self.complete.as_mut().filter(|_| n > 0) else {
            // Without a popup, the arrows bring back what was sent before.
            let sent = match key {
                Key::Up => self.recall(true, window, cx),
                Key::Down => self.recall(false, window, cx),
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
            Key::Close => self.complete = None,
            Key::Accept => {
                let sel = c.sel;
                self.complete_accept(sel, window, cx);
            }
        }
        if let Some(c) = &self.complete {
            self.complete_scroll.scroll_to_item(c.sel);
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Wrap the textarea so the popup sees its keys first.
    pub(crate) fn complete_keys(&self, el: Div, cx: &mut Context<Self>) -> Div {
        el.capture_action(cx.listener(|a, _: &MoveUp, w, cx| a.complete_key(Key::Up, w, cx)))
            .capture_action(cx.listener(|a, _: &MoveDown, w, cx| a.complete_key(Key::Down, w, cx)))
            .capture_action(cx.listener(|a, _: &Escape, w, cx| a.complete_key(Key::Close, w, cx)))
            .capture_action(
                cx.listener(|a, _: &IndentInline, w, cx| a.complete_key(Key::Accept, w, cx)),
            )
            .capture_action(cx.listener(|a, e: &Enter, w, cx| {
                if !e.shift && !e.secondary {
                    a.complete_key(Key::Accept, w, cx)
                }
            }))
    }

    /// The popup above the composer card, if a word is being completed.
    pub(crate) fn render_complete(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (items, loading) = self.complete_items(cx)?;
        let sel = self.complete.as_ref()?.sel;
        if items.is_empty() && !loading {
            return None;
        }
        let pal = crate::theme::palette(cx);
        let row = |i: usize, c: &Hit| {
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
                        a.complete_accept(i, w, cx);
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
                .track_scroll(&self.complete_scroll)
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
    use super::{Complete, Found, Hit, matches, word_at};
    use bunshn_protocol::{CommandInfo, CommandKind, MessageTo, ThreadId};

    fn info(text: &str) -> CommandInfo {
        CommandInfo {
            name: text[1..].trim_start_matches("agent-").to_owned(),
            description: None,
            kind: CommandKind::Command,
            text: text.to_owned(),
        }
    }

    #[test]
    fn finds_the_word() {
        assert_eq!(word_at("/rev", 4), Some((0, '/', "rev")));
        assert_eq!(word_at("  /rev", 6), Some((2, '/', "rev")));
        assert_eq!(word_at("fix /rev", 8), None);
        assert_eq!(word_at("ask @ex", 7), Some((4, '@', "ex")));
        assert_eq!(word_at("use $p now", 6), Some((4, '$', "p")));
        assert_eq!(word_at("a@b", 3), None);
        assert_eq!(word_at("hi ", 3), None);
    }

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

    #[test]
    fn ranks_matches() {
        let list = [
            info("/review"),
            info("/pr-review"),
            info("@agent-explore"),
            info("$pdf"),
        ];
        let texts = |s, q| -> Vec<String> {
            matches(&list, s, q)
                .iter()
                .map(|c| c.text.clone())
                .collect()
        };
        assert_eq!(texts('/', "rev"), ["/review", "/pr-review"]);
        assert_eq!(texts('@', "ex"), ["@agent-explore"]);
        assert_eq!(texts('$', ""), ["$pdf"]);
    }
}
