//! Documents that an agent is writing (`show` with `writing`): they grow beside the chat, can not
//! be typed in until the writer's turn is over, and open by themselves once. Where one may open
//! says `Places::may_bring`; it never takes the keyboard or raises a window.

use gpui_kit::component::text::TextViewState;
use gpui_kit::{
    AnyElement, Context, Entity, FollowMode, InteractiveElement as _, IntoElement as _,
    ParentElement as _, Styled as _, Window, div, px,
};

use bunshn_client::asks::turn_goes_on;
use bunshn_client::words::{BEING_WRITTEN, written_place};
use bunshn_client::workers::is_worker;
use bunshn_protocol::{ShownPlace, Thread, ThreadId, ThreadStatus};

use crate::edits::Key;
use crate::place::Strip;
use crate::settings::PanelTab;
use crate::theme::{self, Palette};
use crate::timeline::{Item, TimelineState, ToolItem};
use crate::{BunshnApp, View, windows};

/// The document that a step shows as one being written.
fn document_of(t: &ToolItem, root: &str) -> Option<ShownPlace> {
    written_place(&t.name, &t.input_json, root).filter(|_| t.ok != Some(false))
}

/// A page follows its end while it is written, until the user scrolls.
pub(crate) fn follow_end(
    view: &Entity<TextViewState>,
    was: &mut bool,
    now: bool,
    cx: &mut Context<BunshnApp>,
) {
    if std::mem::replace(was, now) != now {
        view.read(cx).list_state().set_follow_mode(match now {
            true => FollowMode::Tail,
            false => FollowMode::Normal,
        });
    }
}

/// The foot of a document that is being written.
pub(crate) fn written_foot(pal: &Palette) -> AnyElement {
    div()
        .debug_selector(|| "being-written".into())
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .px(px(12.))
        .py(px(6.))
        .border_t_1()
        .border_color(pal.border)
        .text_size(px(theme::text::SM))
        .text_color(pal.primary)
        .child(crate::sidebar::spinner(pal, theme::glyph::MD))
        .child(BEING_WRITTEN)
        .into_any_element()
}

impl BunshnApp {
    /// The chat of a thread that may write a document here: the open one, or one that works for it.
    fn writer_chat(&self, t: &Thread) -> Option<&TimelineState> {
        match self.selected.as_ref() == Some(&t.id) {
            true => Some(&self.tl),
            false => self.kids.tl.get(&t.id).filter(|_| is_worker(t)),
        }
    }

    /// What a thread showed in its latest turn as a document that it writes.
    pub(crate) fn documents(&self, t: &Thread) -> Vec<ShownPlace> {
        let Some(tl) = self.writer_chat(t) else {
            return Vec::new();
        };
        let root = self.thread_dir(t);
        let mut out = Vec::new();
        for item in &tl.items[tl.turn_start(tl.items.len())..] {
            if let Item::Tool(step) = item
                && let Some(place) = document_of(step, &root)
                && !out.contains(&place)
            {
                out.push(place);
            }
        }
        out
    }

    /// The turn in which a thread writes still runs.
    pub(crate) fn still_writes(&self, t: &Thread) -> bool {
        let items = self.writer_chat(t).map_or(&[][..], |tl| &tl.items);
        let asked = items.iter().filter_map(|i| match i {
            Item::Approval(a) if a.resolved.is_none() => Some(a.tool_name.as_str()),
            _ => None,
        });
        turn_goes_on(t.status, asked)
    }

    /// One name for a document, whoever shows it: the thread it belongs to, and its path there.
    fn document(&self, writer: &ThreadId, place: &ShownPlace) -> Option<Key> {
        match place {
            ShownPlace::File { path, .. } => {
                let its = self.threads.iter().find(|t| t.id == *writer)?;
                let here = self.thread_dir(its) == self.thread_root();
                let owner = self.selected.as_ref().filter(|_| here).unwrap_or(writer);
                Some((owner.clone(), self.document_path(writer, path)))
            }
            ShownPlace::Page(id) => Some(self.page_key(writer, *id)),
            _ => None,
        }
    }

    fn page_key(&self, thread: &ThreadId, id: i64) -> Key {
        (self.top_of(thread), format!("page {id}"))
    }

    /// The documents that are being written stay so while another chat is open: what is typed in
    /// one is not saved in the middle of it.
    pub(crate) fn keep_written(&mut self) {
        let busy = |t: &&Thread| t.status != ThreadStatus::Idle && self.still_writes(t);
        let its = self.threads.iter().filter(busy).flat_map(|t| {
            let its = self.documents(t).into_iter();
            its.filter_map(|p| Some((t.id.clone(), self.document(&t.id, &p)?)))
        });
        let its: Vec<_> = its.collect();
        self.writing.extend(its);
    }

    /// An agent is writing this file now.
    pub(crate) fn being_written(&self, key: &Key) -> bool {
        let busy = |t: &&Thread| t.status != ThreadStatus::Idle;
        self.threads.iter().filter(busy).any(|t| {
            if self
                .writing
                .iter()
                .any(|(by, its)| *by == t.id && its == key)
            {
                return true;
            }
            let its = self.documents(t);
            let mut its = its.iter().filter_map(|p| self.document(&t.id, p));
            its.any(|its| its == *key) && self.still_writes(t)
        })
    }

    /// The same for a page of the scratchpad that the open thread has.
    pub(crate) fn page_written(&self, id: i64) -> bool {
        let top = self.selected.as_ref();
        top.is_some_and(|t| self.being_written(&self.page_key(t, id)))
    }

    /// The same for a place that a thread shows.
    pub(crate) fn document_written(&self, by: &ThreadId, place: &ShownPlace) -> bool {
        let key = self.document(by, place);
        key.is_some_and(|key| self.being_written(&key))
    }

    /// The same for a place that the open thread's agent shows.
    pub(crate) fn place_written(&self, place: &ShownPlace) -> bool {
        let by = self.selected.as_ref();
        by.is_some_and(|by| self.document_written(by, place))
    }

    /// The user sees this document now.
    fn document_in_sight(&self, key: &Key, place: &ShownPlace) -> bool {
        match place {
            ShownPlace::Page(id) => {
                self.in_sight(PanelTab::Scratch) && self.shown_page() == Some(*id)
            }
            _ => self.in_sight(PanelTab::Files) && self.shown_file().as_ref() == Some(key),
        }
    }

    /// An agent finished a step, `call` if it went well, or its turn is `over`: its documents may have grown,
    /// and it may have begun one.
    pub(crate) fn writer_acted(
        &mut self,
        id: &ThreadId,
        call: Option<&str>,
        over: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if over {
            self.writing.retain(|(by, _)| by != id);
        } else {
            self.keep_written();
        }
        let Some(t) = self.threads.iter().find(|t| t.id == *id) else {
            return;
        };
        let its = self.documents(t);
        if its.is_empty() {
            return;
        }
        let begun = call.and_then(|call| self.begun_by(t, call));
        for place in its {
            let Some(key) = self.document(id, &place) else {
                continue;
            };
            if begun.as_ref() == Some(&place) && !self.plans.contains(&key) {
                self.plans.insert(key.clone());
                self.bring_document(id, &key, &place, window, cx);
            } else if matches!(place, ShownPlace::File { .. }) {
                // A page tells of its changes itself.
                if self.document_in_sight(&key, &place) {
                    self.read_grown(&key, window, cx);
                } else if self.shown_file() == Some(key.clone()) {
                    self.files.stale = true;
                }
            }
            if self.document_in_sight(&key, &place) {
                let there = Some((id.clone(), place));
                self.offers.dots.retain(|(_, to)| *to != there);
            }
        }
    }

    /// The document that the step `call` began: no step before it showed the same.
    fn begun_by(&self, t: &Thread, call: &str) -> Option<ShownPlace> {
        let root = self.thread_dir(t);
        let steps = self.writer_chat(t)?.items.iter().filter_map(|i| match i {
            Item::Tool(step) => Some(step),
            _ => None,
        });
        let steps: Vec<&ToolItem> = steps.collect();
        let at = steps.iter().position(|step| step.call_id == call)?;
        let place = document_of(steps[at], &root)?;
        let before = steps[..at].iter().filter_map(|s| document_of(s, &root));
        (!before.into_iter().any(|p| p == place)).then_some(place)
    }

    /// Open a document that was just begun, if that takes nothing from the user. Otherwise a dot
    /// leads there.
    fn bring_document(
        &mut self,
        writer: &ThreadId,
        key: &Key,
        place: &ShownPlace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = match place {
            ShownPlace::Page(_) => PanelTab::Scratch,
            _ => PanelTab::Files,
        };
        let places = &self.settings.places;
        let chat = self.view == View::Chat && self.draft.is_none();
        let in_front = window.is_window_active() || windows::front(cx).is_some();
        let docks = !self.side_seen(Strip::Dock) && places.goes_to(tab) == Strip::Dock;
        // The sidebar may have the keyboard, in its search.
        let room = !docks || self.dock_leaves_sidebar(window, cx);
        if !chat || !room || !places.may_bring(tab, in_front) {
            let to = Some((writer.clone(), place.clone()));
            return self.offer_tab(tab, to, cx);
        }
        if docks {
            // The chat stays in sight, but not in its place: a click on its way answers nothing.
            self.settings.panel_max = false;
            self.moved(cx);
        }
        match place {
            ShownPlace::Page(id) => {
                self.scratch_turn(*id);
                self.show_tab(tab, window, cx);
            }
            _ => {
                self.show_tab(tab, window, cx);
                let (id, path) = key.clone();
                self.in_tool(tab, window, cx, move |app, window, cx| {
                    app.bring_file_of(id, path, window, cx)
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{
        Event, FileText, Request, Response, Role, ShownPlace, ThreadId, ThreadOrigin, ThreadStatus,
        TurnId, Workspace,
    };
    use gpui_kit::{Focusable as _, TestAppContext, VisualTestContext, px, size};

    use super::Strip;
    use crate::net::NetEvent;
    use crate::place::{Opens, Places};
    use crate::settings::PanelTab::{Context as Session, Diff, Files, Scratch};
    use crate::toolwin::tests::Bunshn;

    const PLAN: &str = r#"{"file":"docs/plan.md","writing":true}"#;

    fn id(n: usize) -> ThreadId {
        ThreadId(format!("t{n}"))
    }

    fn key(n: usize) -> (ThreadId, String) {
        (id(n), "docs/plan.md".into())
    }

    impl Bunshn<'_> {
        fn heard(&mut self, ev: Event) {
            self.act(|app, window, cx| {
                app.loading = false;
                let env = app.envs[0].cfg.id.clone();
                app.apply(env, NetEvent::Event(ev), window, cx);
            });
        }

        fn status(&mut self, n: usize, status: ThreadStatus) {
            let t = self.app.read_with(self.cx, |app, _| {
                app.threads.iter().find(|t| t.id == id(n)).cloned().unwrap()
            });
            self.heard(Event::ThreadUpdated(bunshn_protocol::Thread {
                status,
                ..t
            }));
        }

        /// The thread gets a prompt, and works.
        fn asks(&mut self, n: usize) {
            self.act(|app, window, cx| {
                app.input.update(cx, |i, cx| i.focus(window, cx));
            });
            self.status(n, ThreadStatus::Working);
            self.heard(Event::MessageAppended {
                thread_id: id(n),
                role: Role::User,
                text: "Plan it".into(),
                message_id: None,
            });
        }

        fn step(&mut self, n: usize, call: &str, name: &str, input: &str) {
            self.heard(Event::ToolCallStarted {
                thread_id: id(n),
                call_id: call.into(),
                name: name.into(),
                input_summary: String::new(),
                input_json: input.into(),
            });
            self.heard(Event::ToolCallFinished {
                thread_id: id(n),
                call_id: call.into(),
                ok: true,
                output_excerpt: String::new(),
            });
        }

        fn shows(&mut self, n: usize, call: &str, input: &str) {
            self.step(n, call, "mcp__bunshn__show", input);
        }

        fn ends(&mut self, n: usize, ok: bool) {
            self.heard(Event::TurnCompleted {
                thread_id: id(n),
                turn_id: TurnId("turn".into()),
                ok,
                error: (!ok).then(|| "stopped".into()),
                usage: None,
            });
            self.status(n, ThreadStatus::Idle);
        }

        /// The second thread works for the first, in a folder of its own.
        fn sub_thread(&mut self) {
            self.act(|app, _, _| {
                app.threads[1].parent_id = Some(id(1));
                app.threads[1].origin = Some(ThreadOrigin::Agent);
                app.threads[1].workspace = Workspace::Folder {
                    path: "/work/t2".into(),
                };
                app.kids.tl.insert(id(2), Default::default());
            });
        }

        fn shown(&mut self) -> Option<(ThreadId, String)> {
            self.app.read_with(self.cx, |app, _| {
                app.shown_file().filter(|_| app.in_sight(Files))
            })
        }

        fn locked(&mut self, key: &(ThreadId, String)) -> bool {
            self.app.read_with(self.cx, |app, _| app.read_only(key))
        }

        /// The keyboard is in the message box, of the window in front.
        fn types_on(&mut self) {
            let (front, _) = self.keyboard();
            assert_eq!(front, Some(self.main));
            self.act(|app, window, cx| {
                assert!(app.input.read(cx).focus_handle(cx).is_focused(window));
            });
        }

        /// Answer each request for a file with `text`. Gives their paths.
        fn files_are(&mut self, text: &str) -> Vec<String> {
            let mut read = Vec::new();
            self.cx.run_until_parked();
            while let Ok(cmd) = self.asked.try_recv() {
                if let Request::ReadFile { path, .. } = &cmd.req {
                    read.push(path.clone());
                    let f = FileText {
                        path: path.clone(),
                        size: text.len() as u64,
                        text: Some(text.into()),
                        truncated: false,
                        version: Some(text.len().to_string()),
                    };
                    let _ = cmd.reply.try_send(Ok(Response::File(f)));
                    self.cx.run_until_parked();
                }
            }
            read
        }
    }

    #[gpui_kit::test]
    fn a_plan_opens_and_the_keyboard_stays(cx: &mut TestAppContext) {
        for opens in [Opens::Dock, Opens::Tabs, Opens::Windows] {
            for ok in [true, false] {
                let mut b = Bunshn::new(cx);
                b.opens(opens);
                b.asks(1);
                b.serve();
                b.shows(1, "a", PLAN);
                b.types_on();
                // Also when the text comes.
                b.serve();
                b.types_on();
                assert_eq!(b.shown(), Some(key(1)), "{opens:?}");
                assert_eq!(b.dots(), []);
                assert!(b.locked(&key(1)), "{opens:?}: read only");
                b.ends(1, ok);
                b.serve();
                assert!(!b.locked(&key(1)), "{opens:?}: its turn is over");
                b.types_on();
                b.opens(Opens::Dock);
            }
        }
    }

    #[gpui_kit::test]
    fn what_the_user_looks_at_stays(cx: &mut TestAppContext) {
        let mut b = Bunshn::with(Places::docked(&[Diff]), cx);
        b.asks(1);
        b.shows(1, "a", PLAN);
        b.serve();
        assert_eq!((b.shown(), b.dots()), (None, vec![Files]));
        b.act(|app, _, _| assert!(app.in_sight(Diff)));
        b.act(|app, window, cx| app.pick_tab(Files, window, cx));
        b.serve();
        assert_eq!((b.shown(), b.dots()), (Some(key(1)), vec![]));
        // The Session tab gives way. The maximised panel is not opened over the chat.
        let mut b = Bunshn::with(Places::docked(&[Session]), cx);
        b.asks(1);
        b.shows(1, "a", PLAN);
        b.serve();
        assert_eq!(b.shown(), Some(key(1)));
        let mut b = Bunshn::new(cx);
        b.act(|app, _, _| app.settings.panel_max = true);
        b.asks(1);
        b.shows(1, "a", PLAN);
        b.act(|app, _, _| assert!(!app.settings.panel_max));
        // Not over the settings or another view.
        let mut b = Bunshn::new(cx);
        b.asks(1);
        b.act(|app, _, _| app.view = crate::View::Overview);
        b.shows(1, "a", PLAN);
        assert_eq!((b.shown(), b.dots()), (None, vec![Files]));
    }

    #[gpui_kit::test]
    fn only_a_window_that_is_there_opens_behind_another_program(cx: &mut TestAppContext) {
        for opens in [Opens::Dock, Opens::Tabs, Opens::Windows] {
            let mut b = Bunshn::new(cx);
            b.opens(opens);
            b.asks(1);
            let mut at = VisualTestContext::from_window(b.main, b.cx);
            at.deactivate_window();
            b.shows(1, "a", PLAN);
            b.serve();
            let docked = opens == Opens::Dock;
            assert_eq!(b.there(), [], "{opens:?}");
            assert_eq!(b.shown().is_some(), docked, "{opens:?}");
            assert_eq!(b.keyboard().0, None, "nothing comes to the front");
            b.opens(Opens::Dock);
        }
    }

    #[gpui_kit::test]
    fn a_closed_plan_stays_closed_and_opens_from_the_chat(cx: &mut TestAppContext) {
        let mut b = Bunshn::new(cx);
        b.asks(1);
        b.shows(1, "a", PLAN);
        b.serve();
        b.act(|app, window, cx| app.close_panel_tab(Files, window, cx));
        b.step(1, "b", "Write", r#"{"file_path":"docs/plan.md"}"#);
        b.shows(1, "c", PLAN);
        b.serve();
        assert_eq!(b.shown(), None);
        // From its button in the chat, also with another turn begun or the app started again.
        let place = ShownPlace::File {
            path: "docs/plan.md".into(),
            line: None,
        };
        b.act(|app, _, _| {
            app.plans.clear();
            let n = app.tl.items.len();
            let all = app.places(&(0..n), "");
            assert!(all.iter().any(|(p, _)| *p == place));
            assert!(app.place_written(&place));
        });
        b.shows(1, "d", PLAN);
        assert_eq!(b.shown(), None, "the chat knows that it was shown");
        b.act(|app, window, cx| app.go_to(place, window, cx));
        b.serve();
        assert_eq!(b.shown(), Some(key(1)));
        assert!(b.locked(&key(1)));
    }

    #[gpui_kit::test]
    fn the_second_document_has_its_link(cx: &mut TestAppContext) {
        let mut b = Bunshn::new(cx);
        b.sub_thread();
        b.asks(1);
        b.asks(2);
        b.shows(2, "a", PLAN);
        b.serve();
        assert_eq!(b.shown(), Some(key(2)), "a sub-thread's opens too");
        b.types_on();
        b.shows(1, "b", PLAN);
        b.serve();
        assert_eq!((b.shown(), b.dots()), (Some(key(2)), vec![Files]));
        assert!(b.locked(&key(1)) && b.locked(&key(2)));
        b.ends(2, false);
        b.serve();
        assert!(b.locked(&key(1)) && !b.locked(&key(2)));
        // The dot of a sub-thread leads to the file in its folder.
        let mut b = Bunshn::with(Places::docked(&[Diff]), cx);
        b.sub_thread();
        b.asks(2);
        b.shows(2, "a", PLAN);
        b.act(|app, window, cx| app.pick_tab(Files, window, cx));
        b.serve();
        assert_eq!(b.shown(), Some(key(2)));
    }

    #[gpui_kit::test]
    fn the_open_plan_is_read_after_each_step(cx: &mut TestAppContext) {
        let mut b = Bunshn::new(cx);
        b.asks(1);
        b.shows(1, "a", PLAN);
        b.files_are("# Plan\n");
        let write = r#"{"file_path":"docs/plan.md"}"#;
        b.step(1, "b", "Edit", write);
        assert_eq!(b.files_are("# Plan\n\nOne\n"), ["docs/plan.md"]);
        let page = |b: &mut Bunshn| {
            let text = |app: &crate::BunshnApp| app.files.page_text().map(str::to_owned);
            b.app.read_with(b.cx, |app, _| text(app)).unwrap()
        };
        assert_eq!(page(&mut b), "# Plan\n\nOne\n");
        // Its own text also follows the end of the turn, whichever is heard first.
        b.status(1, ThreadStatus::Idle);
        b.heard(Event::TurnCompleted {
            thread_id: id(1),
            turn_id: TurnId("turn".into()),
            ok: true,
            error: None,
            usage: None,
        });
        assert_eq!(b.files_are("# Plan\n\nOne\nTwo\n"), ["docs/plan.md"]);
        assert!(page(&mut b).ends_with("Two\n"));
        // Another turn that does not write it reads nothing.
        b.asks(1);
        b.step(1, "c", "Edit", write);
        assert_eq!(b.files_are(""), [""; 0]);
    }

    #[gpui_kit::test]
    fn the_view_follows_the_end_until_the_user_scrolls(cx: &mut TestAppContext) {
        let mut b = Bunshn::new(cx);
        b.asks(1);
        b.shows(1, "a", PLAN);
        let text = |n: usize| -> String {
            (0..n)
                .map(|i| format!("## Part {i}\n\nWords\n\n"))
                .collect()
        };
        let list = |b: &mut Bunshn| {
            let mut at = VisualTestContext::from_window(b.main, b.cx);
            at.simulate_resize(size(px(1400.), px(700.)));
            at.update(|window, cx| window.draw(cx).clear(cx));
            at.run_until_parked();
            at.update(|window, cx| window.draw(cx).clear(cx));
            assert!(at.debug_bounds("being-written").is_some());
            b.app
                .read_with(b.cx, |app, cx| app.files.page_list(cx).expect("a page"))
        };
        // The page is drawn beside the folders.
        b.act(|app, _, _| app.files.no_folders());
        b.files_are(&text(60));
        let l = list(&mut b);
        assert!(l.is_following_tail());
        let first = l.logical_scroll_top().item_ix;
        assert!(first > 60, "{first} of {}", l.item_count());
        b.step(1, "b", "Edit", "{}");
        b.files_are(&text(90));
        let l = list(&mut b);
        assert!(l.logical_scroll_top().item_ix > first);
        // The user scrolls up: it stays there.
        l.scroll_by(px(-600.));
        l.pause_following_tail();
        let l = list(&mut b);
        let at = l.logical_scroll_top().item_ix;
        b.step(1, "c", "Edit", "{}");
        b.files_are(&text(120));
        assert_eq!(list(&mut b).logical_scroll_top().item_ix, at);
    }

    #[gpui_kit::test]
    fn typed_text_waits_for_the_end_of_the_turn(cx: &mut TestAppContext) {
        const FILE: &str = r#"{"file":"a.rs","writing":true}"#;
        let its = (id(1), "a.rs".to_owned());
        for closed in [false, true] {
            let mut b = Bunshn::new(cx);
            b.type_in_file("mine ");
            let typed = b.text();
            // While the user writes in the file.
            b.status(1, ThreadStatus::Working);
            assert_eq!(b.serve(), [""; 0]);
            b.shows(1, "a", FILE);
            assert!(b.locked(&its));
            b.act(|app, window, cx| app.save_shown(window, cx));
            b.second();
            if closed {
                assert!(!b.act(|app, window, cx| app.edit_close(&its, window, cx)));
            }
            assert!(b.text().starts_with("mine "), "it stays");
            assert_eq!(b.serve(), [""; 0], "the agent writes now, closed: {closed}");
            b.ends(1, true);
            // It is saved as the user leaves it, like any other.
            b.act(|app, window, cx| app.input.update(cx, |i, cx| i.focus(window, cx)));
            b.second();
            assert_eq!(b.serve().last(), Some(&typed), "closed: {closed}");
            b.act(|app, _, _| {
                assert_eq!(app.unsaved_text(&its), None);
                let open = app.file_editor(&its.0, &its.1).is_some();
                assert_eq!(open, !closed, "a closed one goes once it is saved");
            });
        }
    }

    #[gpui_kit::test]
    fn typed_text_waits_too_while_another_chat_is_open(cx: &mut TestAppContext) {
        let mut b = Bunshn::new(cx);
        b.type_in_file("mine ");
        let typed = b.text();
        b.status(1, ThreadStatus::Working);
        b.shows(1, "a", r#"{"file":"a.rs","writing":true}"#);
        b.act(|app, window, cx| app.select(id(2), window, cx));
        b.second();
        assert_eq!(b.serve(), [""; 0]);
        b.ends(1, true);
        b.second();
        assert_eq!(b.serve().last(), Some(&typed));
    }

    /// The panel would take the place of the sidebar, which may have the keyboard.
    #[gpui_kit::test]
    fn a_narrow_window_gets_the_dot(cx: &mut TestAppContext) {
        for (width, opens) in [(1000., false), (1500., true)] {
            let mut b = Bunshn::new(cx);
            let at = VisualTestContext::from_window(b.main, b.cx);
            at.simulate_resize(size(px(width), px(800.)));
            b.asks(1);
            b.shows(1, "a", PLAN);
            b.serve();
            assert_eq!(b.shown().is_some(), opens, "{width}");
            assert_eq!(b.dots().is_empty(), opens, "{width}");
            // A click that was on its way to the chat answers no request there.
            b.act(|app, _, _| assert_eq!(app.below.moved.is_some(), opens));
        }
    }

    #[gpui_kit::test]
    fn a_plan_that_was_opened_at_a_line_stays_where_the_user_is(cx: &mut TestAppContext) {
        let mut b = Bunshn::new(cx);
        b.asks(1);
        b.shows(1, "a", r#"{"file":"a.rs","writing":true}"#);
        b.serve();
        b.act(|app, window, cx| app.open_file_at("a.rs".into(), 1, 0, window, cx));
        b.serve();
        let editor = b.editor();
        b.step(1, "b", "Edit", "{}");
        b.serve();
        assert_eq!(b.editor(), editor, "its search and its place are kept");
    }

    #[gpui_kit::test]
    fn a_page_that_is_written_opens_and_is_read_only(cx: &mut TestAppContext) {
        let mut b = Bunshn::new(cx);
        b.act(|app, window, cx| app.pad_sync(window, cx));
        b.serve();
        b.asks(1);
        b.shows(1, "a", r#"{"page":1,"writing":true}"#);
        b.serve();
        b.types_on();
        b.act(|app, _, _| {
            assert!(app.in_sight(Scratch) && app.settings.places.front(Strip::Dock) == Scratch);
            assert!(app.page_written(1));
        });
        b.ends(1, true);
        b.act(|app, _, _| assert!(!app.page_written(1)));
    }
}
