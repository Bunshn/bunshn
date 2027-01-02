//! Sub-threads in their parent's chat: where their rows go (`workers.rs` draws them), what they
//! ask there, and the chat of one in the side panel.

use std::collections::{HashMap, HashSet};

use bunshn_client::review::split;
use bunshn_client::turn::Detail;
use bunshn_client::words::{UNFINISHED, error_text, one_line};
use bunshn_client::workers::{Load, State, busy_deeper, is_worker};
use bunshn_protocol::{
    MessageTo, Request, Response, Role, Thread, ThreadId, ThreadStatus, TurnInfo,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::diff::Bubble;
use crate::msgbox::{MsgBox, Seat};
use crate::panes::{Key, Open, Panes};
use crate::reports::latest;
use crate::theme::palette;
use crate::timeline::{
    At, Item, Kid, Row, TimelineState, TlRow, ToolItem, blocks, bring, gap, hash, hover_time,
    notes_last, told_row, with_cards, with_workers,
};
use crate::turns::{Chat, Laid, lay};
use crate::workers::helper_key;
use crate::{BunshnApp, TIMELINE_PAGE};

/// The sub-threads that were started together, by the key of the first ([`hash`] of its id).
pub(crate) type Batches = HashMap<u64, Vec<ThreadId>>;

/// The selected thread's sub-threads as the chat shows them.
#[derive(Default)]
pub(crate) struct Kids {
    /// Each child's loaded chat, kept current by its events.
    pub tl: HashMap<ThreadId, TimelineState>,
    /// Of these `tl` has the last reply only, or that is asked for (`Load::Reply`).
    pub brief: HashSet<ThreadId>,
    /// Each child's turns: how many, and when the latest ran.
    pub turns: HashMap<ThreadId, Vec<TurnInfo>>,
    pub batches: Batches,
    /// The panels of the Threads tab.
    pub panes: Panes,
    /// How many agents were opened.
    pub opened: u64,
    /// A message box per sub-thread opened there, so a draft stays with its sub-thread.
    pub boxes: HashMap<ThreadId, MsgBox>,
}

/// A reply as running text, without its Markdown marks, code blocks and tables: what comes
/// before the question it closes on, and that question (empty when it does not end on one).
fn reply_parts(text: &str) -> (String, String) {
    let mut code = false;
    let lines: Vec<_> = text
        .lines()
        .filter_map(|l| {
            if l.trim_start().starts_with("```") {
                code = !code;
                return None;
            }
            let l = l.trim_start_matches(['#', '>', '-', '*', ' ']).trim();
            (!code && !l.is_empty() && !l.starts_with('|')).then_some(l)
        })
        .map(|l| l.replace("**", "").replace('`', ""))
        .collect();
    let mut lead = lines.join(" ");
    let mut question = String::new();
    if let Some(last) = lines.last().filter(|l| l.ends_with('?')) {
        // Of a long last paragraph, only its last sentence is sure to fit.
        let long = last.len() > 160;
        let ends = [". ", "! ", "? "].iter().filter(|_| long);
        let cut = ends
            .filter_map(|e| last.rfind(e))
            .max()
            .map_or(0, |i| i + 2);
        question = last[cut..].to_owned();
        lead.truncate(lead.len() - question.len());
        lead.truncate(lead.trim_end().len());
    }
    // Three lines never show more.
    if let Some((end, _)) = lead.char_indices().nth(600) {
        lead.truncate(end);
    }
    (lead, question)
}

/// The latest turn's outcome. While it works: the step it is on, else its latest step or reply.
/// Otherwise why it failed, else its last reply, with the question it closes on apart (the second
/// string). Nothing of an earlier turn.
pub(crate) fn result_line(
    tl: &TimelineState,
    working: bool,
    step: impl Fn(&ToolItem) -> String,
) -> (String, String) {
    if !working && let Some(e) = &tl.turn_error {
        return (one_line(&error_text(e)), String::new());
    }
    // This turn only: a call that an earlier, stopped turn left open is not running.
    let turn = tl.items[tl.turn_start(tl.items.len())..].iter().rev();
    if !working {
        let reply = turn.clone().find_map(|i| match i {
            Item::Msg {
                role: Role::Assistant,
                text,
                ..
            } => Some(reply_parts(text)),
            _ => None,
        });
        return reply.unwrap_or_default();
    }
    let running = turn.clone().find_map(|i| match i {
        Item::Tool(t) if t.ok.is_none() => Some(step(t)),
        _ => None,
    });
    let latest = || {
        turn.clone().find_map(|i| match i {
            Item::Tool(t) => Some(step(t)),
            Item::Msg {
                role: Role::Assistant,
                text,
                ..
            } => Some(one_line(text)),
            _ => None,
        })
    };
    (running.or_else(latest).unwrap_or_default(), String::new())
}

/// The line that says which chat a thread was started from.
fn is_origin(i: &Item) -> bool {
    let says = |text: &str| {
        let all = ["Started from \u{201c}", "Side chat about \u{201c}"];
        all.iter().any(|s| text.starts_with(s))
    };
    matches!(i, Item::Msg { role: Role::System, text, .. } if says(text))
}

impl BunshnApp {
    /// The selected thread's sub-threads, oldest first.
    pub(crate) fn kid_threads(&self) -> Vec<&Thread> {
        let Some(id) = self.selected.as_ref() else {
            return Vec::new();
        };
        let mut kids: Vec<&Thread> = self
            .threads
            .iter()
            .filter(|t| t.parent_id.as_ref() == Some(id))
            .collect();
        kids.sort_by_key(|t| t.created_at);
        kids
    }

    /// The same, as the chat places them: one row for those that were started in the same turn of
    /// the user's, where the first of them was; a fork or a side chat has its own line.
    pub(crate) fn kid_cards(&self) -> (Vec<Kid<'_>>, Batches) {
        let asked = self.tl.items.iter().filter_map(|i| match i {
            Item::Msg {
                role: Role::User,
                at,
                steered: false,
                ..
            } if i.report().is_none() => Some(*at),
            _ => None,
        });
        let asked: Vec<i64> = asked.collect();
        let mut batches = Batches::new();
        // The turn of the batch that grows, and its key.
        let mut last: Option<(usize, u64)> = None;
        let all = self.kid_threads().into_iter().map(|t| {
            let key = hash(&t.id.0);
            let row = match is_worker(t) {
                false => Some(Row::Beside(key)),
                true => {
                    let turn = asked.partition_point(|at| *at <= t.created_at);
                    let of = last.filter(|(n, _)| *n == turn).map_or(key, |(_, key)| key);
                    last = Some((turn, of));
                    batches.entry(of).or_default().push(t.id.clone());
                    (of == key).then_some(Row::Subs(key, false))
                }
            };
            Kid {
                id: &t.id.0,
                at: t.created_at,
                title: &t.title,
                row,
            }
        });
        let mut kids: Vec<Kid> = all.collect();
        for k in &mut kids {
            if let Some(Row::Subs(key, open)) = &mut k.row {
                *open = self.batch_open(*key, &batches[key]);
            }
        }
        (kids, batches)
    }

    /// Ask for the chat of each sub-thread as far as it is needed and not here yet: of a settled
    /// one its last reply, until it is opened or works again. Those deeper down show only on the
    /// working line and in the Work card, while they work or ask.
    // shortcut: a sub-thread shows its newest page only; page back like the main chat if people
    // read long sub-threads in the panel.
    pub(crate) fn load_kids(&mut self, cx: &mut Context<Self>) {
        let in_sight = self.panes_in_sight(cx);
        let due = |t: &Thread| {
            let has = match self.kids.brief.contains(&t.id) {
                true => Load::Reply,
                false => Load::Page,
            };
            let has = self.kids.tl.contains_key(&t.id).then_some(has);
            let shown = in_sight.contains(&Key::Thread(t.id.clone()));
            let load = Load::due(t, shown, has)?;
            Some((t.id.clone(), load))
        };
        let top = self.selected_thread();
        let deeper = top.map(|t| busy_deeper(t, &self.threads));
        let all = self.kid_threads().into_iter();
        let all = all.chain(deeper.into_iter().flatten());
        // Also a settled one deeper down that has a panel.
        let panels = in_sight.iter().filter_map(|k| match k {
            Key::Thread(id) => self.threads.iter().find(|t| t.id == *id),
            Key::Agent(_) => None,
        });
        let mut seen = HashSet::new();
        let all = all.chain(panels).filter(|t| seen.insert(&t.id));
        let all: Vec<_> = all.filter_map(due).collect();
        for (id, load) in all {
            self.load_kid(id, load, cx);
        }
        self.sync_kid_list();
    }

    fn load_kid(&mut self, id: ThreadId, load: Load, cx: &mut Context<Self>) {
        // A placeholder, so it is asked for once. A reply that is here shows until the page is.
        self.kids.tl.entry(id.clone()).or_default();
        match load {
            Load::Reply => self.kids.brief.insert(id.clone()),
            Load::Page => self.kids.brief.remove(&id),
        };
        let req = Request::GetTimelinePage {
            thread_id: id.clone(),
            before: None,
            limit: load.limit(TIMELINE_PAGE),
        };
        self.request(req, cx, move |app, reply, cx| {
            // More may have been asked for since.
            let waits = app.kids.brief.contains(&id) == (load == Load::Reply);
            if !waits || !app.kids.tl.contains_key(&id) {
                return;
            }
            match reply {
                Some(Ok(Response::TimelinePage { timeline, .. })) if !load.is_enough(&timeline) => {
                    app.load_kid(id, Load::Page, cx);
                }
                Some(Ok(Response::TimelinePage {
                    timeline,
                    more,
                    users_before,
                })) => {
                    let mut tl = TimelineState::from_page(timeline, more, users_before);
                    if let Some(mut old) = app.kids.tl.remove(&id) {
                        // The page does not say it, and its turns are known already.
                        tl.turn_error = old.turn_error.take();
                        tl.follows(old);
                    }
                    app.kids.tl.insert(id.clone(), tl);
                    if let Some(p) = app.kids.panes.get_mut(&Key::Thread(id.clone())) {
                        // Its rows are not those of the reply alone.
                        p.clear_rows();
                    }
                    app.sync_kid_list();
                    app.load_kid_turns(id, cx);
                    cx.notify();
                }
                // Without the placeholder, the next `load_kids` asks again.
                Some(Err(_)) => {
                    app.kids.tl.remove(&id);
                    app.sync_kid_list();
                    cx.notify();
                }
                _ => {}
            }
        });
    }

    /// A sub-thread's turns, also saying whether the last one went wrong before its events
    /// reached this app: a page holds the messages, not how the turn ended.
    pub(crate) fn load_kid_turns(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let req = Request::GetTurns {
            thread_id: id.clone(),
        };
        self.request(req, cx, move |app, reply, cx| {
            if let Some(Ok(Response::Turns(turns))) = reply
                && let Some(tl) = app.kids.tl.get_mut(&id)
            {
                let bad = turns.last().filter(|t| t.ok == Some(false));
                if let Some(t) = bad.filter(|_| tl.turn_error.is_none()) {
                    let known = app.turn_errors.get(&t.turn_id).cloned();
                    tl.turn_error = Some(known.unwrap_or_else(|| UNFINISHED.into()));
                }
                app.kids.turns.insert(id, turns);
                app.sync_kid_list();
                cx.notify();
            }
        });
    }

    /// This sub-thread's panel is in sight.
    pub(crate) fn kid_beside(&self, id: &ThreadId, cx: &App) -> bool {
        self.pane_in_sight(&Key::Thread(id.clone()), cx)
    }

    /// Bring each panel's list in line with its rows. A panel in sight does so as it draws.
    pub(crate) fn sync_kid_list(&mut self) {
        let keys: Vec<Key> = self.kids.panes.open.iter().map(|p| p.key.clone()).collect();
        for key in keys {
            self.sync_pane(&key);
        }
    }

    /// The same for one.
    pub(crate) fn sync_pane(&mut self, key: &Key) {
        let working = self.pane_works(key);
        let Some(p) = self.kids.panes.get_mut(key) else {
            return;
        };
        if let Some(a) = &mut p.agent
            && p.working
            && !working
        {
            // As at the end of a thread's turn: it folds.
            a.tl.turn_open.remove(&a.tl.turn_key());
        }
        p.working = working;
        let (rows, laid, steps_only) = self.pane_rows(key).unwrap_or_default();
        if let Some(p) = self.kids.panes.get_mut(key) {
            bring(&p.list, &p.rows, &rows, true);
            (p.rows, p.laid, p.steps_only) = (rows, laid, steps_only);
        }
    }

    /// Whether the agent of a panel is at work. Of a helper its chat learns how it ended.
    fn pane_works(&mut self, key: &Key) -> bool {
        let n = match key {
            Key::Agent(n) => *n,
            Key::Thread(id) => {
                let t = self.threads.iter().find(|t| t.id == *id);
                return t.is_some_and(|t| t.status == ThreadStatus::Working);
            }
        };
        let Some(w) = self.helper_state(n) else {
            return false;
        };
        let agent = self.kids.panes.get_mut(key).and_then(|p| p.agent.as_mut());
        if let Some(a) = agent {
            a.tl.turn_error = match w.state {
                State::Failed => Some(w.line),
                State::Stopped => Some("interrupted".into()),
                _ => None,
            };
        }
        w.state == State::Working
    }

    /// The chat of a panel.
    pub(crate) fn pane_chat<'a>(&'a self, p: &'a Open) -> Option<Chat<'a>> {
        let thread = self.threads.iter().find(|t| t.id == p.thread)?;
        let tl = match &p.agent {
            Some(a) => &a.tl,
            None => self.kids.tl.get(&p.thread)?,
        };
        Some(Chat {
            of: Some(&p.key),
            tl,
            laid: &p.laid,
            thread: Some(thread),
            root: self.thread_dir(thread),
        })
    }

    /// The room for the text of a panel.
    pub(crate) fn pane_text_w(&self, p: &Open) -> f32 {
        let width = match p.width {
            0. => self.panel_w,
            w => w,
        };
        width - 32.
    }

    /// The rows of a panel, laid out as those of the open chat, and whether a helper gave no
    /// reply, so that its steps show whatever is chosen.
    fn pane_rows(&self, key: &Key) -> Option<(Vec<TlRow>, Laid, bool)> {
        let p = self.kids.panes.get(key)?;
        let chat = self.pane_chat(p)?;
        let (tl, working, helper) = (chat.tl, p.working, p.agent.is_some());
        let none = Vec::new();
        let turns = self.kids.turns.get(&p.thread).filter(|_| !helper);
        let turns = turns.unwrap_or(&none);
        let line = |row| TlRow { row, muted: false };
        // A card at the end says what can be done; of these there is nothing to do.
        let error = tl.turn_error.as_deref();
        let no_card = helper || error == Some(UNFINISHED);
        let stop = !helper && self.stop_of(&p.thread).is_some();
        let mut rows = tl.rows(turns);
        rows.retain(|r| match r.row {
            // The line above the chat says it.
            Row::LoadEarlier => false,
            Row::Error => stop || !no_card,
            // The chat it was started from is beside this one.
            Row::Item(a) => !is_origin(&tl.items[a.ix]),
            _ => true,
        });
        if stop && !rows.iter().any(|r| r.row == Row::Error) {
            rows.push(line(Row::Error));
        }
        let rows = with_workers(rows, tl, helper_key);
        let rows = notes_last(with_cards(rows, tl, &[]), tl, working);
        let turn = &tl.items[tl.turn_start(tl.items.len())..];
        let reply = |i: &Item| matches!(i, Item::Msg { role, .. } if *role == Role::Assistant);
        let steps_only = helper && !working && turn.len() > 1 && !turn.iter().any(reply);
        let detail = match steps_only {
            true => Detail::ShowAll,
            false => self.settings.chat_detail.into(),
        };
        let errors = &self.turn_errors;
        let (mut rows, mut laid) = lay(rows, tl, detail, working, turns, errors, |_| false);
        // The card about it says why.
        if stop || !no_card && error.is_some_and(|e| e != "interrupted") {
            let last = tl.turn_key();
            rows.retain(|r| !matches!(r.row, Row::Why(a) if a.key == last));
        }
        let folds = self.pane_folds(&chat);
        let mut rows = blocks(rows, |key| folds.contains(&key), &tl.older_open);
        if working {
            rows.push(line(Row::Working));
        }
        if !helper {
            let waiting = self.waiting_in(&MessageTo::Thread(p.thread.clone()));
            let waiting = waiting.into_iter();
            rows.extend(waiting.map(|(key, mark)| line(Row::Unsent(key, mark))));
        }
        laid.names = self.names(&chat.root);
        laid.reported = latest(tl);
        Some((rows, laid, steps_only))
    }

    /// The box of a sub-thread's panel, made once: its draft stays with its sub-thread.
    pub(crate) fn make_box(&mut self, id: &ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        if self.kids.boxes.contains_key(id) {
            return;
        }
        let to = MessageTo::Thread(id.clone());
        let left = self.unsent.texts.remove(&to);
        let (typed, comments) = split(&left.map(|u| u.text).unwrap_or_default());
        self.review.put(&to, comments);
        let side = (self.threads.iter()).any(|t| &t.id == id && crate::flow::is_side(t));
        let says = match side {
            true => "Ask on in this side chat",
            false => "Message this sub-thread",
        };
        let mine = MsgBox::new(Seat::Panel(id.clone()), says, typed, window, cx);
        self.kids.boxes.insert(id.clone(), mine);
    }

    /// Show a sub-thread's chat in a panel beside its parent.
    pub(crate) fn open_kid_panel(
        &mut self,
        id: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.in_main_window(window) {
            return self.show_in_main(window, cx, |app, window, cx| {
                app.open_kid_panel(id, window, cx)
            });
        }
        self.show_pane(id, window, cx);
    }

    /// One row of a panel's chat.
    pub(crate) fn render_kid_row(
        &self,
        key: &Key,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let nothing = || div().into_any_element();
        let Some(p) = self.kids.panes.get(key) else {
            return nothing();
        };
        let (Some(chat), Some(&TlRow { row, muted })) = (self.pane_chat(p), p.rows.get(ix)) else {
            return nothing();
        };
        let (tl, turns) = (chat.tl, self.kids.turns.get(&p.thread));
        let turn = |n: usize| turns?.get(n);
        let el = match row {
            Row::Step(_) | Row::Thinking(_) => self.render_step(&chat, row, cx),
            Row::Line(a, _, open) => self.render_step_line(&chat, a, open, cx),
            Row::Turn(a, _) => self.render_turn_head(&chat, a, cx),
            Row::Why(a) => crate::turns::why_row(&chat, a, &pal),
            Row::Plan => match tl.plan.as_deref() {
                Some(plan) => self.render_plan(plan, p.working, cx),
                None => nothing(),
            },
            Row::Changed(n) => match turn(n) {
                Some(t) => self.render_changed_row(t, cx),
                None => nothing(),
            },
            Row::User(a, n) => {
                let reverted = p.agent.is_none() && turn(n).is_some_and(|t| t.reverted);
                self.render_pane_item(p, &chat, a, reverted, false, cx)
            }
            Row::Item(a) => {
                let next = p.rows.get(ix + 1);
                let lined = next.is_some_and(|r| matches!(r.row, Row::Line(..)));
                self.render_pane_item(p, &chat, a, false, lined, cx)
            }
            Row::Live => match &tl.live {
                Some(live) => {
                    let id = format!("kidp-live-{}", p.thread.0);
                    self.chat_markdown(&id, &live.text, None, &pal, cx)
                        .stream_fade(!crate::theme::reduce_motion())
                        .into_any_element()
                }
                None => nothing(),
            },
            Row::Error => self.render_turn_error(&chat, cx),
            Row::Worker(row, edge) => self.render_pane_worker(&chat, row, edge, cx),
            Row::Older(row, n, open) => self.render_older(chat.of, row, n, open, cx),
            Row::Unsent(unsent, mark) => self.render_unsent(unsent, mark, cx),
            Row::Working => self.render_pane_line(&chat, cx),
            // Those of the open chat alone.
            Row::LoadEarlier
            | Row::Links(..)
            | Row::Settle
            | Row::Subs(..)
            | Row::Beside(_)
            | Row::Failed(_)
            | Row::Waiting
            | Row::Setup
            | Row::Merge
            | Row::Rebased => nothing(),
        };
        let above = ix.checked_sub(1).and_then(|i| p.rows.get(i));
        self.chat_row()
            .pt(gap(above.map(|r| r.row), row))
            .when(muted, |d| d.opacity(0.5))
            .child(el)
            .into_any_element()
    }

    /// A message, a request or a note in a panel's chat. `lined`: the line of what was done for it
    /// stands right below.
    fn render_pane_item(
        &self,
        p: &Open,
        chat: &Chat,
        a: At,
        reverted: bool,
        lined: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let (Some(item), Some(t)) = (chat.tl.items.get(a.ix), chat.thread) else {
            return div().into_any_element();
        };
        match item {
            // A helper's words are text: no report card, no files.
            Item::Msg {
                role: Role::User,
                text,
                at,
                ..
            } if p.agent.is_some() => {
                let bubble = Bubble {
                    files: Vec::new(),
                    said: text.as_str().into(),
                    ..Bubble::new(a, None, text, *at)
                };
                self.user_bubble(bubble, cx)
            }
            _ if let Some(report) = item.report() => {
                let last = chat.laid.reported.get(&report.kid);
                let last = last.is_some_and(|(key, _)| *key == a.key);
                self.render_report(item, report, last, Some(t.id.clone()), cx)
            }
            Item::Msg {
                role: Role::User,
                text,
                at,
                ..
            } => {
                let bubble = Bubble {
                    reverted,
                    ..Bubble::new(a, Some(&t.id), text, *at)
                };
                self.user_bubble(bubble, cx)
            }
            Item::Msg {
                role: Role::Assistant,
                text,
                at,
                ..
            } => {
                let group = SharedString::from(format!("kidp-msg-{}", a.key));
                let id = format!("kidp-{}", a.key);
                let width = self.pane_text_w(p);
                let shown = self.rich_text_in(width, id, text, Some(&t.id), &pal, cx);
                let past = chat.laid.past.contains(&a.key);
                div()
                    .group(group.clone())
                    .relative()
                    // Grey when said along the way. Markdown has its own text colour.
                    .child(div().when(past, |d| d.opacity(0.65)).child(shown))
                    .when(self.settings.show_timestamps, |d| {
                        let time = hover_time(*at, group, &pal);
                        d.child(time.when(lined, |d| d.absolute().right_0().bottom_0()))
                    })
                    .into_any_element()
            }
            Item::Msg {
                passed: Some(passed),
                ..
            } => passed.render(a.key, &pal),
            Item::Msg { text, goal, .. } => told_row(text, *goal, &pal),
            Item::HandedOver { info, .. } => self.render_handed_over(&t.id, info, cx),
            Item::Note { card, .. } => self.render_note(&t.id, card, cx),
            Item::Approval(ask) => {
                let card = self.render_approval(ask, Some(t), cx);
                crate::ask::noted(card, ask, &p.cards).into_any_element()
            }
            Item::Tool(_) => div().into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{Event, Role, ThreadId, TurnId};

    use super::{TimelineState, reply_parts, result_line};

    #[core::prelude::v1::test]
    fn a_row_shows_only_the_latest_turn() {
        let id = ThreadId("t".into());
        let say = |role, text: &str| Event::MessageAppended {
            thread_id: id.clone(),
            role,
            text: text.into(),
            message_id: None,
        };
        let start = |call: &str| Event::ToolCallStarted {
            thread_id: id.clone(),
            call_id: call.into(),
            name: "Bash".into(),
            input_summary: call.into(),
            input_json: String::new(),
        };
        let finish = |call: &str| Event::ToolCallFinished {
            thread_id: id.clone(),
            call_id: call.into(),
            ok: true,
            output_excerpt: String::new(),
        };
        let end = |ok: bool| Event::TurnCompleted {
            thread_id: id.clone(),
            turn_id: TurnId("x".into()),
            ok,
            error: (!ok).then(|| "no credit".into()),
            usage: None,
        };
        let mut tl = TimelineState::default();
        let mut after = |evs: Vec<Event>, working: bool| {
            evs.into_iter().for_each(|e| tl.apply(e));
            let step = |t: &super::ToolItem| {
                let verb = if t.ok.is_none() { "Running" } else { "Ran" };
                format!("{verb} {}", t.summary)
            };
            result_line(&tl, working, step).0
        };
        assert_eq!(after(vec![say(Role::User, "Do\nit")], true), "");
        // Two calls at once: the one still running counts, not the latest.
        let two = vec![start("a"), start("b"), finish("b")];
        assert_eq!(after(two, true), "Running a");
        assert_eq!(after(vec![finish("a")], true), "Ran b");
        let reply = say(Role::Assistant, "## Done\n\n- all **good**\n```\nx\n```");
        assert_eq!(after(vec![reply, end(true)], false), "Done all good");
        // The next turn has none of the last one's work or reply.
        let next = vec![say(Role::User, "More")];
        assert_eq!(after(next.clone(), true), "");
        assert_eq!(after(next, false), "");
        // A turn that broke off mid-call says so, and its open call does not count later.
        let broken = vec![start("c"), end(false)];
        assert_eq!(after(broken, false), "Turn failed: no credit");
        assert_eq!(after(vec![say(Role::User, "Again")], true), "");
    }

    #[core::prelude::v1::test]
    fn a_closing_question_is_kept_apart_from_the_text_it_follows() {
        let long = "It went through. ".repeat(100);
        let (lead, question) = reply_parts(&format!("{long}\n\n`dev` or **main**?"));
        assert_eq!(question, "dev or main?");
        assert!(lead.starts_with("It went through.") && lead.len() == 600);
        // In one long paragraph, the question is its last sentence.
        let (lead, question) = reply_parts(&format!(
            "{}Shall I push it?",
            "It went through. ".repeat(20)
        ));
        assert_eq!(question, "Shall I push it?");
        assert!(lead.ends_with("through."));
        assert_eq!(
            reply_parts("Why? Because."),
            ("Why? Because.".into(), "".into())
        );
        assert_eq!(reply_parts("Ship it?"), ("".into(), "Ship it?".into()));
    }
}
