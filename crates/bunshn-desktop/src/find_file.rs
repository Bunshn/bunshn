//! "Find a file" over the list of files in the Files tab: the search that `@` in the message box
//! has (`Request::FindFiles`). The server looks, and is asked one thing at a time, so that fast
//! typing in a large project neither waits nor piles up.

use bunshn_protocol::{MessageTo, Request, Response, ThreadId};
use gpui_kit::component::{
    Sizable as _,
    input::{Input, InputEvent, InputState},
};
use gpui_kit::*;

use crate::BunshnApp;
use crate::files::{Row, file_name, folder};
use crate::sidebar::icon;
use crate::theme::{palette, text};
use crate::windows::{KeepWindow as _, UpdateAt as _};

/// So many files and folders are asked for.
const MOST: u32 = 100;

pub(crate) struct FindFile {
    pub(crate) query: Entity<InputState>,
    /// What was asked for, and the files that fit it, best first. The last ones stay until the
    /// next ones come.
    found: Option<(String, Result<Vec<String>, String>)>,
    asking: bool,
    /// What was typed when Enter was pressed: its answer may still be on its way.
    enter: Option<String>,
}

/// The box above a list in Files.
pub(crate) fn find_box(query: &Entity<InputState>, cx: &App) -> Div {
    let glass = icon("search").text_color(palette(cx).muted_fg);
    let input = Input::new(query).small().cleanable(true).prefix(glass);
    div().flex_none().p_2().child(input)
}

impl FindFile {
    fn query(
        typed: SharedString,
        window: &mut Window,
        cx: &mut Context<BunshnApp>,
    ) -> Entity<InputState> {
        let query = cx.new(|cx| {
            let input = InputState::new(window, cx).placeholder("Find a file");
            input.clean_on_escape().default_value(typed)
        });
        cx.subscribe_at(
            &query,
            window,
            |app, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => app.find_file(window, cx),
                InputEvent::PressEnter { .. } => {
                    app.file_find.enter = Some(app.file_find.typed(cx));
                    app.open_found(window, cx);
                }
                _ => {}
            },
        )
        .detach();
        query
    }

    pub(crate) fn new(window: &mut Window, cx: &mut Context<BunshnApp>) -> Self {
        Self {
            query: Self::query(SharedString::default(), window, cx),
            found: None,
            asking: false,
            enter: None,
        }
    }

    fn typed(&self, cx: &App) -> String {
        self.query.read(cx).value().trim().to_owned()
    }
}

impl BunshnApp {
    /// The box is drawn in `window` from now on.
    pub(crate) fn find_house(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.file_find.query.read(cx).value();
        self.file_find.query = FindFile::query(typed, window, cx);
        // An answer for the old window may be lost.
        self.file_find.asking = false;
        self.find_file(window, cx);
    }

    /// Another thread has other files.
    pub(crate) fn find_anew(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.file_find.found = None;
        self.find_file(window, cx);
    }

    /// Ask for the files that fit what is typed.
    pub(crate) fn find_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.file_find.typed(cx);
        if query.is_empty() {
            self.file_find.found = None;
            return cx.notify();
        }
        let Some(id) = self.files.thread.clone().filter(|_| !self.file_find.asking) else {
            return;
        };
        let req = Request::FindFiles {
            to: MessageTo::Thread(id.clone()),
            query: query.clone(),
            limit: MOST,
        };
        let Some(rx) = self.dispatch(req) else {
            return;
        };
        self.file_find.asking = true;
        cx.spawn_in(window, async move |this, cx| {
            let reply = rx.recv().await.ok();
            let _ = this.update_at(cx, |app, window, cx| {
                app.file_find.asking = false;
                let found = match reply {
                    Some(Ok(Response::Paths(mut paths))) => {
                        paths.retain(|p| !p.ends_with('/'));
                        Ok(paths)
                    }
                    Some(Err(e)) => Err(e),
                    // The connection is gone: the next key asks again.
                    _ => return,
                };
                app.files_found(id, query, found, window, cx);
            });
        })
        .detach();
    }

    fn files_found(
        &mut self,
        id: ThreadId,
        query: String,
        found: Result<Vec<String>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typed = self.file_find.typed(cx);
        let here = self.files.thread.as_ref() == Some(&id);
        let newest = here && typed == query;
        if here && !typed.is_empty() {
            self.file_find.found = Some((query, found));
            cx.notify();
        }
        match newest {
            true => self.open_found(window, cx),
            false => self.find_file(window, cx),
        }
    }

    /// Enter opens the best one, when it is the answer to what is typed.
    fn open_found(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.file_find.typed(cx);
        let Some((_, found)) = self.file_find.found.as_ref().filter(|f| f.0 == typed) else {
            return;
        };
        let best = found.as_ref().ok().and_then(|f| f.first()).cloned();
        if self.file_find.enter.take() == Some(typed)
            && let Some(path) = best
        {
            self.open_file(path, window, cx);
        }
    }

    /// The files that were found, in place of the tree. None while nothing is typed.
    pub(crate) fn render_found(&self, cx: &mut Context<Self>) -> Option<Vec<AnyElement>> {
        let (query, found) = self.file_find.found.as_ref()?;
        let pal = palette(cx);
        let note = |says: String| {
            let note = div().p_3().text_size(px(text::MD));
            vec![note.text_color(pal.muted_fg).child(says).into_any_element()]
        };
        let paths = match found {
            Ok(paths) if paths.is_empty() => {
                return Some(note(format!("No file matches “{query}”.")));
            }
            Ok(paths) => paths,
            Err(e) => return Some(note(e.clone())),
        };
        let rows = paths.iter().map(|path| {
            let row = Row {
                path: path.clone(),
                name: file_name(path).to_owned(),
                beside: Some(folder(path).to_owned()),
                ..Row::default()
            };
            self.file_row(&pal, row, cx)
        });
        Some(rows.collect())
    }
}

#[cfg(test)]
mod tests {
    use async_channel::Receiver;
    use gpui_kit::{TestAppContext, VisualTestContext};

    use crate::net::Cmd;
    use crate::settings::PanelTab;
    // Not the one of gpui, which would expand to itself.
    use core::prelude::v1::test;

    use super::*;

    fn window(
        cx: &mut TestAppContext,
    ) -> (Entity<BunshnApp>, Receiver<Cmd>, &mut VisualTestContext) {
        let (app, cx) = crate::drawn::main_window(cx);
        let (cmds, asked) = async_channel::unbounded();
        app.update_in(cx, |app, window, cx| {
            app.envs[0].cmds = cmds;
            app.envs[0].status = crate::net::Status::Connected;
            app.threads = vec![crate::drawn::working(1), crate::drawn::working(2)].into();
            app.select(ThreadId("t1".into()), window, cx);
            app.set_panel_tab(PanelTab::Files, window, cx);
            app.files.no_folders();
        });
        cx.run_until_parked();
        (app, asked, cx)
    }

    fn put(app: &Entity<BunshnApp>, text: &str, cx: &mut VisualTestContext) {
        let query = app.read_with(cx, |app, _| app.file_find.query.clone());
        cx.update(|window, cx| window.focus(&query.focus_handle(cx), cx));
        query.update_in(cx, |q, window, cx| q.set_value("", window, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_input(text);
        cx.run_until_parked();
    }

    /// The searches that were asked for: in which thread, for what.
    fn searches(asked: &Receiver<Cmd>) -> Vec<(String, String, Cmd)> {
        let all = std::iter::from_fn(|| asked.try_recv().ok());
        all.filter_map(|cmd| match &cmd.req {
            Request::FindFiles { to, query, .. } => {
                let thread = to.thread().unwrap().0.clone();
                Some((thread, query.clone(), cmd))
            }
            _ => None,
        })
        .collect()
    }

    fn answer(cmd: &Cmd, paths: &[&str], cx: &mut VisualTestContext) {
        let paths = paths.iter().map(|p| (*p).to_owned()).collect();
        let _ = cmd.reply.try_send(Ok(Response::Paths(paths)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn listed(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) -> Option<Vec<String>> {
        app.read_with(cx, |app, _| {
            app.file_find.found.as_ref().map(|f| f.1.clone().unwrap())
        })
    }

    #[gpui_kit::test]
    fn one_search_runs_at_a_time_and_the_last_word_wins(cx: &mut TestAppContext) {
        let (app, asked, cx) = window(cx);
        put(&app, "fetch", cx);
        let first = searches(&asked);
        assert_eq!(first.len(), 1, "one key, one search, and no pile of them");
        assert_eq!((first[0].0.as_str(), first[0].1.as_str()), ("t1", "f"));
        // Enter waits for the answer to all that is typed.
        cx.simulate_keystrokes("enter");
        answer(&first[0].2, &["f.rs", "src/"], cx);
        assert_eq!(listed(&app, cx).unwrap(), ["f.rs"], "folders are no files");
        assert_eq!(app.read_with(cx, |app, _| app.files.shown_path()), None);
        let next = searches(&asked);
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].1, "fetch");
        answer(&next[0].2, &["src/fetch.rs", "a/fetch.rs"], cx);
        let shown = app.read_with(cx, |app, _| app.files.shown_path());
        assert_eq!(shown.as_deref(), Some("src/fetch.rs"));
        assert_eq!(listed(&app, cx).unwrap().len(), 2, "the list stays");
        assert!(searches(&asked).is_empty());
        // Esc brings the folders back.
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(listed(&app, cx), None);
        assert!(searches(&asked).is_empty());
    }

    #[gpui_kit::test]
    fn another_thread_is_searched_anew(cx: &mut TestAppContext) {
        let (app, asked, cx) = window(cx);
        put(&app, "a", cx);
        let old = searches(&asked);
        app.update_in(cx, |app, window, cx| {
            app.select(ThreadId("t2".into()), window, cx)
        });
        cx.run_until_parked();
        answer(&old[0].2, &["of-the-first.rs"], cx);
        assert_eq!(listed(&app, cx), None);
        let new = searches(&asked);
        assert_eq!(new.len(), 1);
        assert_eq!((new[0].0.as_str(), new[0].1.as_str()), ("t2", "a"));
        answer(&new[0].2, &[], cx);
        assert_eq!(listed(&app, cx), Some(vec![]));
    }
}
