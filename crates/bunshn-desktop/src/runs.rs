//! The commands that a thread's agent, or an action of the user, runs on terminals: their buttons in the chat, their card in
//! the Session tab and their tabs in the terminal drawer (`terminal.rs`).

use bunshn_client::words::shorten_cmd;
use bunshn_protocol::{Request, Response, Run, RunOp, ThreadId};
use gpui_kit::component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::cards::{glyph, mono};
use crate::panel::{dot, page_tab, page_tabs, tip};
use crate::settings::PanelTab;
use crate::sidebar::{icon, rel_time};
use crate::theme::{self, Palette, palette};
use crate::{BunshnApp, View, upsert};

/// A command in one line, as its step in the chat names it.
pub(crate) fn run_label(run: &Run, root: &str) -> String {
    if let Some(name) = &run.action {
        return name.clone();
    }
    let command = shorten_cmd(&run.command, root);
    match command.trim().split_once('\n') {
        Some((first, _)) => format!("{} \u{2026}", first.trim_end()),
        None => command.trim().to_owned(),
    }
}

/// A command by its label: an action by its name, any other as code.
fn named(run: &Run, label: String) -> Div {
    match run.action {
        Some(_) => div().text_size(px(theme::text::SM)).child(label),
        None => mono(label, theme::text::SM),
    }
    .truncate()
}

/// How a command is: a green dot while it runs, then how it ended.
pub(crate) fn run_mark(run: &Run, pal: &Palette) -> AnyElement {
    let (name, colour) = match (run.ended_at, run.code) {
        (None, _) => {
            let live = dot(pal).mx(px(4.)).bg(pal.success_fg);
            return live.into_any_element();
        }
        (_, None) => ("circle-stop", pal.muted_fg),
        (_, Some(0)) => ("circle-check", pal.muted_fg),
        (_, Some(_)) => ("circle-x", pal.error_fg),
    };
    glyph(name, theme::glyph::MD, colour).into_any_element()
}

/// For how long it runs, from a minute on.
pub(crate) fn run_time(run: &Run) -> Option<String> {
    let long = run.ended_at.is_none() && crate::timeline::now_ms() - run.started_at >= 60_000;
    long.then(|| rel_time(run.started_at))
}

impl BunshnApp {
    /// The open thread's commands, oldest first.
    pub(crate) fn runs_here(&self) -> &[Run] {
        let runs = self.selected.as_ref().and_then(|id| self.runs.get(id));
        runs.map_or(&[], Vec::as_slice)
    }

    pub(crate) fn run_here(&self, id: u64) -> Option<&Run> {
        self.runs_here().iter().find(|r| r.id == id)
    }

    /// Ask for the open thread's commands. Changes come by themselves from then on.
    pub(crate) fn runs_sync(&self, cx: &mut Context<Self>) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        let req = Request::GetRuns {
            thread_id: thread_id.clone(),
        };
        self.request(req, cx, move |app, reply, cx| {
            // Without a reply the connection dropped, and it is asked again at the next.
            let Some(Ok(Response::Runs(mut runs))) = reply else {
                return reply.map_or((), |r| app.on_reply(Some(r), cx));
            };
            // The list may be from just before an end that we have heard of.
            for old in app.runs.remove(&thread_id).iter().flatten() {
                let ended = runs.iter_mut().find(|r| r.id == old.id);
                if let Some(run) = ended.filter(|_| old.ended_at.is_some()) {
                    run.clone_from(old);
                }
            }
            app.runs.insert(thread_id, runs);
            cx.notify();
        });
    }

    pub(crate) fn run_changed(&mut self, thread_id: ThreadId, run: Run, cx: &mut Context<Self>) {
        let here = self.selected.as_ref() == Some(&thread_id);
        let runs = self.runs.entry(thread_id).or_default();
        let old = runs.iter().find(|r| r.id == run.id);
        let news = old.is_none_or(|old| old.ended_at != run.ended_at);
        upsert(runs, run, |r| &r.id);
        // Only the Session tab shows the last line.
        let s = &self.settings;
        if here && (news || s.details_open && s.panel_tab == PanelTab::Context) {
            cx.notify();
        }
    }

    /// A command is off the list. The tab before it comes to the front, and without any the
    /// drawer goes.
    pub(crate) fn run_removed(
        &mut self,
        thread_id: ThreadId,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let runs = self.runs.entry(thread_id.clone()).or_default();
        let before = runs.iter().take_while(|r| r.id != id).last().map(|r| r.id);
        runs.retain(|r| r.id != id);
        let next = runs.first().map(|r| r.id);
        self.terms.remove(&(thread_id.clone(), id));
        let own = self.terms.contains_key(&(thread_id.clone(), 0));
        let here = self.selected.as_ref() == Some(&thread_id);
        if self.term_front.get(&thread_id) == Some(&id) {
            match before.or(own.then_some(0)).or(next) {
                Some(n) => _ = self.term_front.insert(thread_id, n),
                None => {
                    self.term_front.remove(&thread_id);
                    if here && std::mem::take(&mut self.term_open) {
                        window.focus(&self.focus, cx);
                    }
                }
            }
        }
        if here {
            cx.notify();
        }
    }

    /// The open thread's agent shows one of its commands. The terminal opens if the user has none
    /// open and did not close one in this thread; otherwise the tab gets a dot.
    pub(crate) fn offer_run(&mut self, id: u64, cx: &mut Context<Self>) {
        let quiet = |id| self.offers.quiet.contains(id);
        let quiet = self.selected.as_ref().is_none_or(quiet);
        let free = self.offers.term_by_agent || !self.term_open && !quiet;
        if self.view == View::Chat && free {
            self.show_terminal(id, cx);
            self.offers.term_by_agent = true;
        } else {
            self.offers.run = Some(id);
            cx.notify();
        }
    }

    fn run_op(&self, id: u64, op: RunOp, cx: &mut Context<Self>) {
        if let Some(thread_id) = self.selected.clone() {
            self.fire(Request::Run { thread_id, id, op }, cx);
        }
    }

    pub(crate) fn stop_run_button(&self, run: &Run, cx: &mut Context<Self>) -> Button {
        let id = run.id;
        Button::new(("stop-run", id))
            .icon(icon("square"))
            .ghost()
            .xsmall()
            .on_click(cx.listener(move |app, _, _, cx| {
                cx.stop_propagation();
                app.run_op(id, RunOp::Stop, cx)
            }))
    }

    /// What runs, for the Session tab: in one line, and as a list.
    pub(crate) fn render_runs(&self, cx: &mut Context<Self>) -> Option<(String, AnyElement)> {
        let pal = palette(cx);
        let root = self.thread_root();
        let (mut names, mut rows) = (Vec::new(), Vec::new());
        for run in self.runs_here().iter().filter(|r| r.ended_at.is_none()) {
            let (id, name) = (run.id, run_label(run, &root));
            let small = |text: String| {
                div()
                    .text_size(px(theme::text::XS))
                    .text_color(pal.muted_fg)
                    .child(text)
            };
            let last = Some(run.last_line.clone()).filter(|l| !l.is_empty());
            let row = div()
                .id(("run", id))
                .flex()
                .items_center()
                .gap(px(8.))
                .mx(px(-6.))
                .px(px(6.))
                .py(px(4.))
                .rounded(px(5.))
                .cursor_pointer()
                .hover(|s| s.bg(pal.accent))
                .on_click(cx.listener(move |app, _, _, cx| app.show_terminal(id, cx)))
                .child(run_mark(run, &pal))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(named(run, name.clone()))
                        .children(last.map(|l| small(l).truncate())),
                )
                .children(run_time(run).map(small))
                .child(self.stop_run_button(run, cx).tooltip("Stop"));
            names.push(name);
            rows.push(row);
        }
        let list = div().flex().flex_col().children(rows);
        (!names.is_empty()).then(|| (names.join(", "), list.into_any_element()))
    }

    /// The tabs of the terminal drawer: the user's own shell, and the commands.
    pub(crate) fn render_term_tabs(&self, front: u64, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let root = self.thread_root();
        let label = |mark: AnyElement| div().flex().items_center().gap(px(6.)).child(mark);
        let own = label(glyph("terminal", theme::glyph::MD, pal.muted_fg).into_any_element());
        let own = page_tab(
            "term-tab".into(),
            own.child("You"),
            front == 0,
            &pal,
            None::<fn(&mut Self, &mut Window, &mut Context<Self>)>,
            cx,
        )
        .on_click(cx.listener(|app, _, window, cx| app.pick_terminal(0, window, cx)));
        let runs = self.runs_here().iter().map(|run| {
            let id = run.id;
            let shown = self.offers.run == Some(id);
            let name = run_label(run, &root);
            // About where the tab cuts it off.
            let cut = name != run.command || name.chars().count() > 20;
            let label = label(run_mark(run, &pal))
                .min_w_0()
                .child(named(run, name))
                .children(shown.then(|| dot(&pal)));
            let close = move |app: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
                app.run_op(id, RunOp::Remove, cx)
            };
            page_tab(
                format!("term-tab-{id}").into(),
                label,
                front == id,
                &pal,
                run.ended_at.map(|_| close),
                cx,
            )
            .when(cut, |d| d.tooltip(tip(run.command.clone())))
            .on_click(cx.listener(move |app, _, window, cx| app.pick_terminal(id, window, cx)))
        });
        let runs: Vec<_> = runs.collect();
        let actions = self.action_buttons(cx);
        page_tabs("term-tabs", &self.term_tabs)
            .items_center()
            .child(own)
            .children(runs)
            .when(actions.len() > 1, |d| {
                let line = div().flex_none().w(px(1.)).h(px(16.)).mx(px(6.));
                d.child(line.bg(pal.border))
            })
            .children(
                actions
                    .into_iter()
                    .map(|a| div().flex_none().mx(px(2.)).child(a)),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use async_channel::Receiver;
    use bunshn_protocol::{EphemeralEvent, Request, Response, Run, RunOp, ShownPlace, ThreadId};
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};

    use crate::net::Cmd;
    use crate::{BunshnApp, drawn};

    fn run(id: u64, code: Option<i32>) -> Run {
        Run {
            id,
            command: format!("command {id}"),
            started_at: 0,
            ended_at: code.map(|_| 1),
            code,
            last_line: "ready".into(),
            action: None,
            setup: false,
        }
    }

    fn here() -> ThreadId {
        ThreadId("t1".into())
    }

    /// The window with the thread "t1" open, in which these commands run, and what it asks.
    fn window(
        runs: Vec<Run>,
        cx: &mut TestAppContext,
    ) -> (Entity<BunshnApp>, Receiver<Cmd>, &mut VisualTestContext) {
        let (app, cx) = drawn::app(cx);
        let (cmds, asked) = async_channel::unbounded();
        app.update_in(cx, |app, window, cx| {
            app.envs[0].cmds = cmds;
            app.settings.details_open = false;
            app.threads = vec![drawn::working(1), drawn::working(2)];
            app.select(here(), window, cx);
        });
        answer(&asked, runs, cx);
        (app, asked, cx)
    }

    /// Draw the window and answer what it asks. Gives the questions about terminals in short.
    fn answer(asked: &Receiver<Cmd>, runs: Vec<Run>, cx: &mut VisualTestContext) -> String {
        let mut said = Vec::new();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        while let Ok(cmd) = asked.try_recv() {
            let answer = match cmd.req {
                Request::GetRuns { .. } => Response::Runs(runs.clone()),
                Request::OpenTerminal { .. } => {
                    said.push("shell".to_owned());
                    Response::Terminal {
                        scrollback: b"$ ".to_vec(),
                        end: 2,
                        fresh: true,
                    }
                }
                Request::TerminalInput { data, .. } => {
                    said.push(format!("to the shell {data:?}"));
                    Response::Ok
                }
                Request::Run { id, op, .. } => match op {
                    RunOp::Open { cols, rows } => {
                        assert!(cols > 20 && rows > 5, "{cols} x {rows}");
                        said.push(format!("open {id}"));
                        // Made on a larger terminal, by a program that asks where its cursor is.
                        Response::RunOpened {
                            scrollback: b"\x1b[24;1Hone\x1b[25;1Htwo\x1b[6n".to_vec(),
                            end: 100,
                            cols: 200,
                            rows: 30,
                        }
                    }
                    RunOp::Resize { .. } => Response::Ok,
                    op => {
                        said.push(format!("{op:?} {id}"));
                        Response::Ok
                    }
                },
                _ => continue,
            };
            let _ = cmd.reply.try_send(Ok(answer));
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        said.join(", ")
    }

    /// All that is on a command's terminal here, without its blank lines.
    fn text(app: &Entity<BunshnApp>, id: u64, cx: &mut VisualTestContext) -> String {
        app.update(cx, |app, _| {
            let v = app.terms.get_mut(&(here(), id)).expect("no terminal");
            v.scroll(1000);
            v.select_start(0, 0);
            v.scroll(-1000);
            v.select_to(999, 999);
            let text = v.selected_text().unwrap_or_default();
            v.clear_selection();
            let lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
            lines.collect::<Vec<_>>().join("|")
        })
    }

    #[gpui_kit::test]
    fn a_command_has_a_terminal_beside_the_users_own(cx: &mut TestAppContext) {
        let (app, asked, cx) = window(vec![run(7, None), run(8, Some(1))], cx);
        let asks = |cx: &mut VisualTestContext| answer(&asked, Vec::new(), cx);
        let pick = |id: u64, cx: &mut VisualTestContext| {
            app.update_in(cx, |app, window, cx| app.pick_terminal(id, window, cx));
            asks(cx)
        };
        let press_enter = |cx: &mut VisualTestContext| {
            cx.simulate_keystrokes("enter");
            asks(cx)
        };
        assert_eq!(asks(cx), "");
        // To watch a command starts no shell. The server answers the program, not this window.
        assert_eq!(pick(7, cx), "open 7");
        assert_eq!(text(&app, 7, cx), "one|two");
        assert_eq!(press_enter(cx), "Input([13]) 7");
        let print = |offset, cx: &mut VisualTestContext| {
            let ev = EphemeralEvent::RunOutput {
                thread_id: here(),
                id: 7,
                offset,
                data: b"!\x1b[6n".to_vec(),
            };
            app.update(cx, |app, cx| app.apply_terminal_event(ev, cx));
            asks(cx)
        };
        assert_eq!(print(100, cx), "");
        assert_eq!(text(&app, 7, cx), "one|two!");
        // Something was missed: all of it is asked for again.
        assert_eq!(print(900, cx), "open 7");
        assert_eq!(text(&app, 7, cx), "one|two");

        // The user's own is there as before.
        assert_eq!(pick(0, cx), "shell");
        assert_eq!(press_enter(cx), "to the shell [13]");

        // One that has ended takes no keys, and leaves its last line for how it ended.
        assert_eq!(pick(8, cx), "open 8");
        assert_eq!(press_enter(cx), "");
        let rows = |id, app: &BunshnApp| app.terms[&(here(), id)].rows;
        app.read_with(cx, |app, _| assert_eq!(rows(8, app) + 1, rows(7, app)));

        // What is put away gives way to the tab before it, and the last one to the chat.
        let remove = |id, cx: &mut VisualTestContext| {
            app.update_in(cx, |app, window, cx| {
                app.run_removed(here(), id, window, cx);
                app.term_open.then(|| app.term_at().unwrap().1)
            })
        };
        assert_eq!(remove(8, cx), Some(7));
        app.update(cx, |app, _| _ = app.terms.remove(&(here(), 0)));
        assert_eq!(remove(7, cx), None);
    }

    #[gpui_kit::test]
    fn an_agents_terminal_opens_only_where_the_user_has_none(cx: &mut TestAppContext) {
        let both = || vec![run(7, None), run(8, None)];
        let (app, asked, cx) = window(both(), cx);
        // Which terminal is in front, whether it has the keyboard, and the tab with a dot.
        let now = |cx: &mut VisualTestContext| {
            app.update_in(cx, |app, window, _| {
                let front = app.term_open.then(|| app.term_at().unwrap().1);
                (front, app.term_focus.is_focused(window), app.offers.run)
            })
        };
        let show = |id, cx: &mut VisualTestContext| {
            app.update_in(cx, |app, window, cx| {
                app.agent_shows(&here(), ShownPlace::Run(id), window, cx)
            });
            now(cx)
        };
        let select = |id: ThreadId, cx: &mut VisualTestContext| {
            app.update_in(cx, |app, window, cx| app.select(id, window, cx));
            answer(&asked, both(), cx);
            now(cx)
        };
        let toggle = |cx: &mut VisualTestContext| {
            app.update_in(cx, |app, window, cx| app.toggle_terminal(window, cx));
        };
        let pick = |id, cx: &mut VisualTestContext| {
            app.update_in(cx, |app, window, cx| app.pick_terminal(id, window, cx));
            now(cx)
        };
        assert_eq!(show(7, cx), (Some(7), false, None));
        assert_eq!(show(8, cx), (Some(8), false, None));
        // It goes with its thread, as nobody used it.
        assert_eq!(select(ThreadId("t2".into()), cx).0, None);
        select(here(), cx);
        app.read_with(cx, |app, _| assert!(app.terms.is_empty()));

        // Not over a terminal that the user opened.
        app.update(cx, |app, _| app.term_front.clear());
        toggle(cx);
        assert_eq!(show(7, cx), (Some(0), true, Some(7)));
        assert_eq!(pick(8, cx), (Some(8), true, Some(7)));
        assert_eq!(pick(7, cx), (Some(7), true, None));

        // Nor again after the user closed it.
        toggle(cx);
        assert_eq!(show(8, cx).0, None);
    }

    #[gpui_kit::test]
    fn an_end_is_not_undone_by_an_older_list(cx: &mut TestAppContext) {
        let (app, asked, cx) = window(vec![run(7, None)], cx);
        app.update(cx, |app, cx| {
            app.runs_sync(cx);
            app.run_changed(here(), run(7, Some(0)), cx);
        });
        answer(&asked, vec![run(7, None), run(9, None)], cx);
        app.read_with(cx, |app, _| {
            assert_eq!(app.runs_here(), [run(7, Some(0)), run(9, None)]);
        });
    }
}
