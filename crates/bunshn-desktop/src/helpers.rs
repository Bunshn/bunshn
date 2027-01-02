//! A harness's own sub-agents (`bunshn_client::helpers`): what is asked about them, and the steps
//! and messages of the one the side panel shows.

use bunshn_client::helpers::Open;
use bunshn_client::workers::{self, Call, Worker, is_helper};
use bunshn_protocol::{HelperNow, Request, Response, Thread, ThreadId, ThreadStatus, ToolCall};
use gpui_kit::*;

use crate::BunshnApp;
use crate::panes::Key;
use crate::timeline::{Item, TimelineState, ToolItem};

/// A helper with a panel of its own (`panes.rs`).
pub(crate) struct Pane {
    pub open: Open,
    /// The helper it is a step of: only that one's steps say how it ended.
    up: Option<Open>,
    pub title: SharedString,
    pub tl: TimelineState,
    /// How its call stood as it was opened, for when nothing here has the call any more.
    ended: (Option<bool>, String),
    /// Which panel it is; answers to an earlier one are dropped.
    pub n: u64,
}

impl Pane {
    /// It is a step of the helper shown before it.
    pub(crate) fn follows(&mut self, mut up: Pane) {
        // Its answer would be to the old pane.
        up.open.lost();
        self.up = Some(up.open);
    }

    fn of(&mut self, call: &str) -> Option<&mut Open> {
        let all = std::iter::once(&mut self.open).chain(&mut self.up);
        all.into_iter().find(|o| o.call_id == call)
    }
}

fn step<'a>(tl: &'a TimelineState, call: &str) -> Option<(usize, &'a ToolItem)> {
    let mut all = tl.items.iter().enumerate();
    all.find_map(|(ix, i)| match i {
        Item::Tool(t) if t.call_id == call => Some((ix, t)),
        _ => None,
    })
}

/// The row of a helper, for its call `c`. `open`: the turn it is in still goes on.
pub(crate) fn worker(
    thread: &ThreadId,
    c: &ToolItem,
    now: Option<&HelperNow>,
    open: bool,
) -> Worker {
    let call = Call {
        id: &c.call_id,
        summary: &c.summary,
        input_json: &c.input_json,
        output: c.output.as_deref().unwrap_or_default(),
        ok: c.ok,
        began: c.started_at,
        ended: c.finished_at,
        now,
    };
    workers::helper(thread, call, open)
}

impl BunshnApp {
    /// The chat of a thread, if it is loaded here.
    pub(crate) fn chat_of(&self, id: &ThreadId) -> Option<&TimelineState> {
        match self.selected.as_ref() == Some(id) {
            true => Some(&self.tl),
            false => self
                .kids
                .tl
                .get(id)
                .filter(|_| !self.kids.brief.contains(id)),
        }
    }

    fn helper_pane(&self, n: u64) -> Option<(&Pane, &Thread)> {
        let p = self.kids.panes.get(&Key::Agent(n))?.agent.as_ref()?;
        let t = self.threads.iter().find(|t| t.id == p.open.thread)?;
        Some((p, t))
    }

    fn helper_mut(&mut self, n: u64) -> Option<&mut Pane> {
        self.kids.panes.get_mut(&Key::Agent(n))?.agent.as_mut()
    }

    /// The numbers of the agents with a panel, of `thread` or of all.
    fn helpers_open(&self, thread: Option<&ThreadId>) -> Vec<u64> {
        let all = self.kids.panes.open.iter().filter_map(|p| p.agent.as_ref());
        let its = all.filter(|a| thread.is_none_or(|t| a.open.thread == *t));
        its.map(|a| a.n).collect()
    }

    /// How the helper in a panel stands.
    pub(crate) fn helper_state(&self, n: u64) -> Option<Worker> {
        let (p, t) = self.helper_pane(n)?;
        let call = p.open.call_id.as_str();
        let chat = self.chat_of(&t.id);
        let here = chat.and_then(|tl| Some((tl, step(tl, call)?)));
        let (ok, output, latest) = match here {
            Some((tl, (ix, c))) => {
                let latest = ix >= tl.turn_start(tl.items.len());
                (c.ok, c.output.clone().unwrap_or_default(), latest)
            }
            None => {
                let its = |c: &&ToolCall| c.call_id == call;
                let up = p.up.iter().flat_map(|u| &u.timeline.tool_calls).find(its);
                let (ok, output) = up.map_or_else(
                    || p.ended.clone(),
                    |c| (c.ok, c.output_excerpt.clone().unwrap_or_default()),
                );
                (ok, output, true)
            }
        };
        let call = Call {
            id: call,
            summary: "",
            input_json: "",
            output: &output,
            ok,
            began: 0,
            ended: None,
            now: self.helpers.now(&t.id, call),
        };
        let open = t.status != ThreadStatus::Idle && latest;
        Some(workers::helper(&t.id, call, open))
    }

    /// Show a helper's steps and messages in a read-only panel. Its call is a step of the
    /// thread's chat, or of the helper in a panel.
    pub(crate) fn open_helper(
        &mut self,
        thread: ThreadId,
        call: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.in_main_window(window) {
            return self.show_in_main(window, cx, |app, window, cx| {
                app.open_helper(thread, call, window, cx)
            });
        }
        let shown = self
            .kids
            .panes
            .open
            .iter()
            .find(|p| (p.agent.as_ref()).is_some_and(|a| a.open.is(&thread, &call)));
        if let Some(key) = shown.map(|p| p.key.clone()) {
            return self.show_agent_front(key, window, cx);
        }
        let in_chat = self.chat_of(&thread).and_then(|tl| step(tl, &call));
        let nested = in_chat.is_none();
        let from = self.kids.panes.open.iter().find_map(|p| {
            let a = p.agent.as_ref().filter(|a| a.open.thread == thread)?;
            Some((a.n, step(&a.tl, &call)?))
        });
        let found = in_chat.or(from.map(|(_, at)| at));
        let Some((title, ended)) = found.map(|(_, c)| {
            let ended = (c.ok, c.output.clone().unwrap_or_default());
            (worker(&thread, c, None, false).title, ended)
        }) else {
            return;
        };
        let from = from.filter(|_| nested).map(|(n, _)| n);
        self.kids.opened += 1;
        let pane = Pane {
            open: Open::new(thread.clone(), call.clone()),
            up: None,
            title: title.into(),
            tl: TimelineState::default(),
            ended,
            n: self.kids.opened,
        };
        let n = pane.n;
        match from {
            // A step of an agent: shown in that agent's panel.
            Some(from) => self.helper_in_place(from, pane, window, cx),
            None => self.show_agent_pane(thread, pane, window, cx),
        }
        self.ask_helper(n, &call, cx);
        let up = self.helper_mut(n).and_then(|p| p.up.as_ref());
        if let Some(up) = up.map(|u| u.call_id.clone()) {
            self.ask_helper(n, &up, cx);
        }
        self.sync_kid_list();
    }

    /// A call of `thread` ended: a helper in a panel that it was is asked again.
    pub(crate) fn helper_call_ended(
        &mut self,
        thread: &ThreadId,
        call: &str,
        cx: &mut Context<Self>,
    ) {
        for n in self.helpers_open(Some(thread)) {
            let its = self.helper_mut(n).is_some_and(|p| p.open.is(thread, call));
            if its {
                self.ask_shown_helper(n, call, cx);
            }
        }
    }

    /// The server of the thread that `req` is about answers for helpers.
    fn shows_helpers(&self, req: &Request) -> bool {
        self.helper_servers.contains(&self.route(req).cfg.id)
    }

    /// Ask what is new of the helper in panel `n`, or of the one it is a step of.
    pub(crate) fn ask_helper(&mut self, n: u64, call: &str, cx: &mut Context<Self>) {
        let open = self.helper_mut(n).and_then(|p| p.of(call));
        if let Some(req) = open.and_then(Open::ask) {
            self.send_helper(n, req, cx);
        }
    }

    fn send_helper(&mut self, n: u64, req: Request, cx: &mut Context<Self>) {
        let Request::GetHelper { call_id, .. } = &req else {
            return;
        };
        let call = call_id.clone();
        let shows = self.shows_helpers(&req);
        let Some(p) = self.helper_mut(n) else {
            return;
        };
        if !shows {
            if let Some(o) = p.of(&call) {
                o.lost();
            }
            return;
        }
        self.request(req, cx, move |app, reply, cx| {
            let Some(p) = app.helper_mut(n) else {
                return;
            };
            let Some(o) = p.of(&call) else {
                return;
            };
            let Some(Ok(Response::Helper(new))) = reply else {
                return o.lost();
            };
            let next = o.take(new);
            let mut tl = TimelineState::from_page(p.open.timeline.clone(), false, 0);
            tl.follows(std::mem::take(&mut p.tl));
            p.tl = tl;
            app.sync_kid_list();
            cx.notify();
            if let Some(req) = next {
                app.send_helper(n, req, cx);
            }
        });
    }

    /// An agent's steps are asked for only while its panel is shown.
    fn ask_shown_helper(&mut self, n: u64, call: &str, cx: &mut Context<Self>) {
        if self.pane_in_sight(&Key::Agent(n), cx) {
            self.ask_helper(n, call, cx);
        } else if let Some(p) = self.kids.panes.get_mut(&Key::Agent(n)) {
            p.stale = true;
        }
    }

    /// The panel of agent `n` came into sight: ask for what it missed.
    pub(crate) fn helper_seen(&mut self, n: u64, cx: &mut Context<Self>) {
        let p = self.kids.panes.get_mut(&Key::Agent(n));
        if !p.is_some_and(|p| std::mem::take(&mut p.stale)) {
            return;
        }
        // Also those above it: only their steps say how this one ended.
        let calls: Vec<String> = self.helper_mut(n).map_or_else(Vec::new, |p| {
            let all = std::iter::once(&p.open).chain(&p.up);
            all.map(|o| o.call_id.clone()).collect()
        });
        for call in calls {
            self.ask_helper(n, &call, cx);
        }
    }

    /// Ask what the helpers did last, once for each chat loaded here that has any.
    pub(crate) fn ask_helpers(&mut self, cx: &mut Context<Self>) {
        let open = self.selected.iter().map(|id| (id, &self.tl));
        let kids = self.kids.tl.iter();
        let kids = kids.filter(|(id, _)| !self.kids.brief.contains(*id));
        let has = |tl: &TimelineState| {
            let mut all = tl.items.iter();
            all.any(|i| matches!(i, Item::Tool(t) if is_helper(&t.name)))
        };
        let due: Vec<ThreadId> = open
            .chain(kids)
            .filter(|(id, tl)| !self.helpers_asked.contains(*id) && has(tl))
            .map(|(id, _)| id.clone())
            .collect();
        for id in due {
            let req = Request::GetHelpers {
                thread_id: id.clone(),
            };
            if !self.shows_helpers(&req) {
                continue;
            }
            self.helpers_asked.insert(id.clone());
            self.request(req, cx, move |app, reply, cx| {
                if let Some(Ok(Response::Helpers(all))) = reply
                    && !all.is_empty()
                {
                    app.helpers.put(&id, all);
                    cx.notify();
                }
            });
        }
    }

    /// `EphemeralEvent::ShowsHelpers`, on each new connection of the server `env`.
    pub(crate) fn helpers_shown_by(&mut self, env: String, cx: &mut Context<Self>) {
        self.helper_servers.insert(env.clone());
        let of = |app: &Self, id: &ThreadId| {
            let req = Request::GetHelpers {
                thread_id: id.clone(),
            };
            app.route(&req).cfg.id == env
        };
        let mut asked = std::mem::take(&mut self.helpers_asked);
        asked.retain(|id| !of(self, id));
        self.helpers_asked = asked;
        for n in self.helpers_open(None) {
            let thread = self.helper_pane(n).map(|(p, _)| p.open.thread.clone());
            if !thread.is_some_and(|id| of(self, &id)) {
                continue;
            }
            let Some(p) = self.helper_mut(n) else {
                continue;
            };
            let mut calls = Vec::new();
            for o in std::iter::once(&mut p.open).chain(&mut p.up) {
                o.lost();
                calls.push(o.call_id.clone());
            }
            for call in calls {
                self.ask_helper(n, &call, cx);
            }
        }
        cx.notify();
    }

    /// `EphemeralEvent::HelperChanged`. Draws only if a row's line changes.
    pub(crate) fn helper_changed(
        &mut self,
        thread: ThreadId,
        helper: HelperNow,
        cx: &mut Context<Self>,
    ) {
        let call = helper.call_id.clone();
        let says = |app: &Self| {
            let now = app.helpers.now(&thread, &call);
            now.map(|n| (n.line.clone(), n.said))
        };
        let was = says(self);
        self.helpers.hear(&thread, helper);
        let here = self.selected.as_ref() == Some(&thread) || self.kids.tl.contains_key(&thread);
        if here && was != says(self) {
            cx.notify();
        }
        for n in self.helpers_open(Some(&thread)) {
            self.ask_shown_helper(n, &call, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use async_channel::{Receiver, unbounded};
    use bunshn_client::helpers::KEPT;
    use bunshn_protocol::{
        EphemeralEvent, Event, HelperNow, HelperSteps, Message, Request, Response, Role, ThreadId,
        ToolCall,
    };
    use gpui_kit::{
        Entity, FollowMode, ListOffset, Modifiers, TestAppContext, VisualTestContext, px,
    };

    use crate::BunshnApp;
    use crate::drawn::{app, project, working};
    use crate::net::{Cmd, NetEvent};
    use crate::settings::PanelTab;
    use crate::timeline::{Row, TimelineState, TlRow, hash};

    fn t1() -> ThreadId {
        ThreadId("t1".into())
    }

    fn hear(app: &Entity<BunshnApp>, cx: &mut VisualTestContext, ev: NetEvent) {
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.apply(env, ev, window, cx);
        });
        cx.run_until_parked();
    }

    fn changed(
        app: &Entity<BunshnApp>,
        cx: &mut VisualTestContext,
        call: &str,
        line: &str,
        rev: u64,
    ) {
        let helper = HelperNow {
            call_id: call.into(),
            line: line.into(),
            // Of these the steps are "Reading".
            said: !line.starts_with('R'),
            rev,
        };
        let ev = EphemeralEvent::HelperChanged {
            thread_id: t1(),
            helper,
        };
        hear(app, cx, NetEvent::Ephemeral(ev));
    }

    fn done(app: &Entity<BunshnApp>, cx: &mut VisualTestContext, call: &str, ok: bool) {
        let ev = Event::ToolCallFinished {
            thread_id: t1(),
            call_id: call.into(),
            ok,
            output_excerpt: "no luck".into(),
        };
        hear(app, cx, NetEvent::Event(ev));
    }

    /// A working chat with the helpers "h" (Look) and "g" (Read), of a server that shows their
    /// steps if `told`.
    fn chat(
        cx: &mut TestAppContext,
        told: bool,
    ) -> (Entity<BunshnApp>, &mut VisualTestContext, Receiver<Cmd>) {
        let (app, cx) = app(cx);
        let (net, sent) = unbounded::<Cmd>();
        app.update(cx, |app, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.envs[0].cmds = net;
            app.put_project(env, project("p", "t1"));
            app.threads = vec![working(1)].into();
            app.selected = Some(t1());
            app.tl.apply(Event::MessageAppended {
                thread_id: t1(),
                role: Role::User,
                text: "go".into(),
                message_id: None,
            });
            for (call, what) in [("h", "Look"), ("g", "Read")] {
                app.tl.apply(Event::ToolCallStarted {
                    thread_id: t1(),
                    call_id: call.into(),
                    name: "Agent".into(),
                    input_summary: String::new(),
                    input_json: format!(r#"{{"description":"{what}"}}"#),
                });
            }
            cx.notify();
        });
        cx.run_until_parked();
        if told {
            hear(&app, cx, NetEvent::Ephemeral(EphemeralEvent::ShowsHelpers));
        }
        (app, cx, sent)
    }

    /// What was asked about helpers since the last call.
    fn asked(sent: &Receiver<Cmd>) -> Vec<(String, Cmd)> {
        let all = std::iter::from_fn(|| sent.try_recv().ok());
        all.filter_map(|c| match &c.req {
            Request::GetHelpers { .. } => Some(("all".into(), c)),
            Request::GetHelper { call_id, .. } => Some((call_id.clone(), c)),
            _ => None,
        })
        .collect()
    }

    fn names(asked: &[(String, Cmd)]) -> Vec<&str> {
        asked.iter().map(|(n, _)| n.as_str()).collect()
    }

    fn answer(cx: &mut VisualTestContext, cmd: &Cmd, said: &str, calls: Vec<ToolCall>) {
        let said = Message {
            id: 1,
            thread_id: t1(),
            role: Role::Assistant,
            text: said.into(),
            created_at: 0,
            message_id: None,
        };
        let steps = HelperSteps {
            messages: vec![said],
            tool_calls: calls,
            rev: 5,
            cut: false,
        };
        cmd.reply.try_send(Ok(Response::Helper(steps))).unwrap();
        cx.run_until_parked();
    }

    fn click(cx: &mut VisualTestContext, name: &'static str) {
        let at = cx.debug_bounds(name).expect(name).center();
        cx.simulate_click(at, Modifiers::default());
        cx.run_until_parked();
    }

    /// The panel of the helper opened last.
    fn shown(app: &BunshnApp) -> &crate::panes::Open {
        let mut all = app.kids.panes.open.iter().rev();
        all.find(|p| p.agent.is_some()).expect("a helper")
    }

    fn texts(app: &BunshnApp) -> Vec<String> {
        let p = shown(app).agent.as_ref().unwrap();
        let all = p.tl.items.iter().filter_map(|i| match i {
            crate::timeline::Item::Msg { text, .. } => Some(text.clone()),
            crate::timeline::Item::Tool(t) => Some(t.call_id.clone()),
            _ => None,
        });
        all.collect()
    }

    #[gpui_kit::test]
    fn the_row_of_a_helper_says_what_it_does_and_ends_with_its_last_message(
        cx: &mut TestAppContext,
    ) {
        let (app, cx, _sent) = chat(cx, true);
        let line = |app: &BunshnApp| {
            let mut rows = app.work.rows.iter();
            rows.find(|(_, w)| w.title == "Look")
                .unwrap()
                .1
                .line
                .clone()
        };
        changed(&app, cx, "h", "Reading a.txt", 1);
        app.read_with(cx, |app, _| assert_eq!(line(app), "Reading a.txt"));
        changed(&app, cx, "h", "Found it", 2);
        done(&app, cx, "h", true);
        app.read_with(cx, |app, _| assert_eq!(line(app), "Found it"));
    }

    #[gpui_kit::test]
    fn a_click_opens_a_helper_whose_steps_are_known_and_else_unfolds_its_row(
        cx: &mut TestAppContext,
    ) {
        let (app, cx, sent) = chat(cx, true);
        let unfolded = |app: &BunshnApp| super::step(&app.tl, "h").unwrap().1.expanded;
        click(cx, "worker-Look");
        app.read_with(cx, |app, _| {
            assert!(unfolded(app) && app.kids.panes.open.is_empty());
        });
        asked(&sent);
        changed(&app, cx, "h", "Reading a.txt", 1);
        click(cx, "worker-Look");
        let get = asked(&sent);
        assert_eq!(names(&get), ["h"]);
        answer(cx, &get[0].1, "On it", Vec::new());
        app.read_with(cx, |app, _| {
            assert!(app.settings.places.on_show(PanelTab::Thread));
            assert_eq!(texts(app), ["On it"]);
            // Its message, and the spinner.
            assert_eq!(shown(app).list.item_count(), 2);
        });
        assert_eq!(cx.debug_bounds("kid-box"), None, "no message box");
        // Its call fails: the last row says why, and it is asked for what it may have missed.
        done(&app, cx, "h", false);
        assert_eq!(names(&asked(&sent)), ["h"]);
        app.read_with(cx, |app, _| {
            let n = shown(app).agent.as_ref().unwrap().n;
            assert_eq!(app.helper_state(n).unwrap().line, "no luck");
        });
    }

    #[gpui_kit::test]
    fn a_helper_is_asked_for_only_while_open_and_only_of_a_server_that_shows_them(
        cx: &mut TestAppContext,
    ) {
        let (app, cx, sent) = chat(cx, false);
        changed(&app, cx, "h", "Reading", 1);
        click(cx, "worker-Look");
        assert_eq!(names(&asked(&sent)), [""; 0]);
        hear(&app, cx, NetEvent::Ephemeral(EphemeralEvent::ShowsHelpers));
        // The open one is caught up, and the chat is asked about once.
        let mut all = asked(&sent);
        all.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(names(&all), ["all", "h"]);
        answer(cx, &all[1].1, "On it", Vec::new());
        changed(&app, cx, "h", "Writing", 7);
        assert_eq!(names(&asked(&sent)), ["h"]);
        app.update_in(cx, |app, window, cx| {
            app.close_panel_tab(PanelTab::Thread, window, cx);
        });
        changed(&app, cx, "h", "Done", 8);
        assert_eq!(names(&asked(&sent)), [""; 0]);
        // A new connection has to say it again.
        hear(&app, cx, NetEvent::Version("1".into()));
        app.update(cx, |app, _| assert!(app.helper_servers.is_empty()));
    }

    #[gpui_kit::test]
    fn a_reader_of_a_long_helper_stays_at_the_same_text_as_old_steps_go(cx: &mut TestAppContext) {
        let (app, cx, sent) = chat(cx, true);
        asked(&sent);
        changed(&app, cx, "h", "Reading", 1);
        click(cx, "worker-Look");
        let step = |i: usize| ToolCall {
            thread_id: t1(),
            call_id: format!("c{i}"),
            name: "Read".into(),
            input_summary: "a.txt".into(),
            input_json: String::new(),
            ok: Some(true),
            output_excerpt: None,
            after_message_id: 1,
            started_at: 0,
            finished_at: None,
        };
        let full = (0..KEPT).map(step).collect();
        app.update(cx, |app, _| {
            app.settings.chat_detail = crate::settings::ChatDetail::Summarised;
        });
        answer(cx, &asked(&sent)[0].1, "On it", full);
        // The user opens the line of its steps.
        let line = app.read_with(cx, |app, _| shown(app).laid.lines[0][0]);
        app.update(cx, |app, cx| {
            let key = shown(app).key.clone();
            let tl = app.chat_mut(Some(&key)).unwrap();
            tl.line_open.insert(crate::turns::step_key(line), true);
            cx.notify();
        });
        cx.run_until_parked();
        let at = |app: &BunshnApp, call: &str| {
            let its = |r: &TlRow| matches!(r.row, Row::Step(a) if a.key == hash(call));
            shown(app).rows.iter().position(its)
        };
        app.update(cx, |app, _| {
            shown(app).list.set_follow_mode(FollowMode::Normal);
            shown(app).list.scroll_to(ListOffset {
                item_ix: at(app, "c49").expect("the line is open"),
                offset_in_item: px(0.),
            });
        });
        changed(&app, cx, "h", "Reading", 9);
        answer(cx, &asked(&sent)[0].1, "On it", vec![step(KEPT)]);
        app.read_with(cx, |app, _| {
            assert_eq!(at(app, "c0"), None);
            let top = shown(app).list.logical_scroll_top().item_ix;
            assert_eq!(at(app, "c49"), Some(top));
        });
    }

    /// In Minimal its steps are folded away, unless there is nothing else of it.
    #[gpui_kit::test]
    fn a_helper_without_a_reply_shows_its_steps(cx: &mut TestAppContext) {
        let (app, cx, sent) = chat(cx, true);
        app.update(cx, |app, _| {
            app.settings.chat_detail = crate::settings::ChatDetail::Minimal;
        });
        changed(&app, cx, "h", "Reading", 1);
        click(cx, "worker-Look");
        done(&app, cx, "h", true);
        let steps = |app: &BunshnApp| {
            let rows = shown(app).rows.iter();
            rows.filter(|r| matches!(r.row, Row::Step(_))).count()
        };
        for (reply, want) in [(Some("Found it"), 0), (None, 2)] {
            let say = |id, role, text: &str| Message {
                id,
                thread_id: t1(),
                role,
                text: text.into(),
                created_at: 0,
                message_id: None,
            };
            let call = |n: i32| ToolCall {
                thread_id: t1(),
                call_id: format!("c{n}"),
                name: "Read".into(),
                input_summary: "a.txt".into(),
                input_json: String::new(),
                ok: Some(true),
                output_excerpt: None,
                after_message_id: 1,
                started_at: 0,
                finished_at: None,
            };
            let mut messages = vec![say(1, Role::User, "Look")];
            messages.extend(reply.map(|text| say(2, Role::Assistant, text)));
            let timeline = bunshn_protocol::Timeline {
                messages,
                tool_calls: vec![call(1), call(2)],
                ..Default::default()
            };
            app.update(cx, |app, cx| {
                let key = shown(app).key.clone();
                *app.chat_mut(Some(&key)).unwrap() = TimelineState::from_page(timeline, false, 0);
                cx.notify();
            });
            cx.run_until_parked();
            app.read_with(cx, |app, _| {
                assert_eq!(steps(app), want, "{reply:?}");
                assert_eq!(shown(app).steps_only, reply.is_none());
            });
        }
        drop(sent);
    }

    #[gpui_kit::test]
    fn two_helpers_do_not_mix_and_one_inside_another_opens_from_it(cx: &mut TestAppContext) {
        let (app, cx, sent) = chat(cx, true);
        asked(&sent);
        for call in ["h", "g", "in"] {
            changed(&app, cx, call, "Reading", 1);
        }
        click(cx, "worker-Look");
        let look = asked(&sent);
        click(cx, "worker-Read");
        let read = asked(&sent);
        answer(cx, &look[0].1, "from Look", Vec::new());
        app.read_with(cx, |app, _| assert_eq!(texts(app), [""; 0]));
        let inner = |ok| ToolCall {
            thread_id: t1(),
            call_id: "in".into(),
            name: "Agent".into(),
            input_summary: "deeper".into(),
            input_json: String::new(),
            ok,
            output_excerpt: None,
            after_message_id: 1,
            started_at: 0,
            finished_at: None,
        };
        answer(cx, &read[0].1, "from Read", vec![inner(None)]);
        app.read_with(cx, |app, _| assert_eq!(texts(app), ["from Read", "in"]));
        click(cx, "worker-deeper");
        let both = asked(&sent);
        assert_eq!(names(&both), ["in", "g"]);
        answer(cx, &both[0].1, "from in", Vec::new());
        answer(cx, &both[1].1, "from Read", vec![inner(Some(true))]);
        app.read_with(cx, |app, _| {
            assert_eq!(texts(app), ["from in"]);
            // The one it is in says that it ended: no spinner is left.
            assert_eq!(shown(app).list.item_count(), 1);
        });
    }
}
