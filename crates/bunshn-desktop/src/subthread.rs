//! Sub-threads in their parent's chat: one card per child, where its latest turn began. The card
//! shows that turn (its prompt, its work, then what runs, the reply or why it failed) and asks the
//! child's question; a click opens the child's chat in the side panel.

use std::collections::HashMap;

use bunshn_client::review::{brief, split};
use bunshn_client::words::{
    UNFINISHED, describe, ended_verb, error_text, fmt_secs, one_line, shorten,
};
use bunshn_protocol::{
    ChildReport, MessageTo, Request, Response, Role, Thread, ThreadId, ThreadStatus, TurnInfo,
};
use gpui_kit::component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{InputEvent, Textarea, TextareaState},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::cards::{glyph, mono};
use crate::settings::PanelTab;
use crate::sidebar::{icon, spinner};
use crate::theme::palette;
use crate::timeline::{Item, Kid, TimelineState, ToolItem, hash, now_ms};
use crate::{BunshnApp, TIMELINE_PAGE};
use bunshn_client::words::run_summary;

/// The selected thread's sub-threads as the chat shows them.
pub(crate) struct Kids {
    /// Each child's loaded chat, kept current by its events.
    pub tl: HashMap<ThreadId, TimelineState>,
    /// Each child's turns: how many, and when the latest ran.
    pub turns: HashMap<ThreadId, Vec<TurnInfo>>,
    /// The sub-thread shown in the side panel.
    pub panel: Option<ThreadId>,
    /// A message box per sub-thread opened there, so a draft stays with its sub-thread.
    pub inputs: HashMap<ThreadId, Entity<TextareaState>>,
    /// The panel's rows: the sub-thread's items, its streaming reply, then the working spinner or
    /// why its turn failed.
    pub list: ListState,
}

impl Default for Kids {
    fn default() -> Self {
        Self {
            tl: HashMap::new(),
            turns: HashMap::new(),
            panel: None,
            inputs: HashMap::new(),
            list: ListState::new(0, ListAlignment::Top, px(600.)),
        }
    }
}

/// Where the latest turn's items begin. `None`: its prompt is older than the loaded page.
fn turn_at(tl: &TimelineState) -> Option<usize> {
    let start = tl.turn_start(tl.items.len());
    let asked = tl.items.get(start).is_some_and(Item::is_user);
    (asked || !tl.more).then_some(start)
}

/// The prompt that started the latest turn, as one line.
fn prompt(tl: &TimelineState) -> Option<String> {
    match tl.items.get(turn_at(tl)?)? {
        Item::Msg {
            role: Role::User,
            text,
            ..
        } => Some(match ChildReport::parse(text) {
            Some(report) => report.heading(),
            None => brief(&bunshn_protocol::split_attachments(text).1)
                .split_whitespace()
                .take(60)
                .collect::<Vec<_>>()
                .join(" "),
        }),
        _ => None,
    }
}

/// The finished steps of the latest turn; none when part of the turn is not loaded.
fn work(tl: &TimelineState) -> Vec<&ToolItem> {
    turn_at(tl).map_or_else(Vec::new, |start| {
        tl.steps(start..tl.items.len(), start, &[])
            .map(|(_, t)| t)
            .filter(|t| t.ok.is_some())
            .collect()
    })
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

/// `Turn 2 \u{b7} 1m 12s`: which turn is the latest and how long it took, or has taken so far.
/// What is not known, and the number of an only turn, is left out.
pub(crate) fn turn_label(turns: &[TurnInfo], running: bool, now: i64) -> String {
    let number = (turns.len() > 1).then(|| format!("Turn {}", turns.len()));
    let took = turns.last().and_then(|t| {
        // Turns that do not match the thread's state are about to be fetched again.
        let end = match (running, t.finished_at) {
            (true, None) => now,
            (false, Some(end)) => end,
            _ => return None,
        };
        let secs = (end - t.started_at) / 1000;
        (t.started_at > 0 && secs > 0).then(|| fmt_secs(secs))
    });
    let parts: Vec<_> = number.into_iter().chain(took).collect();
    parts.join(" \u{b7} ")
}

/// Where in time the card goes: where the latest turn began. A first turn began with the thread.
fn placed_at(created_at: i64, turns: &[TurnInfo]) -> i64 {
    match turns {
        [_, .., last] => last.started_at.max(created_at),
        _ => created_at,
    }
}

/// Text in at most `lines` lines, cut with an ellipsis.
fn clamped(text: String, lines: usize) -> Div {
    div().w_full().line_clamp(lines).text_ellipsis().child(text)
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

    /// The same, as the chat places their cards: in the order their latest turns began.
    pub(crate) fn kid_cards(&self) -> Vec<Kid<'_>> {
        let mut kids: Vec<_> = self
            .kid_threads()
            .into_iter()
            .map(|t| Kid {
                id: &t.id.0,
                at: placed_at(
                    t.created_at,
                    self.kids.turns.get(&t.id).map_or(&[], Vec::as_slice),
                ),
                title: &t.title,
            })
            .collect();
        kids.sort_by_key(|k| k.at);
        kids
    }

    /// Ask for the chat of each sub-thread that has none yet.
    // shortcut: a sub-thread shows its newest page only; page back like the main chat if people
    // read long sub-threads in the panel.
    pub(crate) fn load_kids(&mut self, cx: &mut Context<Self>) {
        let missing: Vec<ThreadId> = self
            .kid_threads()
            .iter()
            .map(|t| t.id.clone())
            .filter(|id| !self.kids.tl.contains_key(id))
            .collect();
        for id in missing {
            // A placeholder, so the page is asked for once.
            self.kids.tl.insert(id.clone(), TimelineState::default());
            self.request(
                Request::GetTimelinePage {
                    thread_id: id.clone(),
                    before: None,
                    limit: TIMELINE_PAGE,
                },
                cx,
                move |app, reply, cx| match reply {
                    Some(Ok(Response::TimelinePage {
                        timeline,
                        more,
                        users_before,
                    })) if app.kids.tl.contains_key(&id) => {
                        let tl = TimelineState::from_page(timeline, more, users_before);
                        app.kids.tl.insert(id.clone(), tl);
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
                },
            );
        }
        self.sync_kid_list();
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
                if tl.turn_error.is_none() && turns.last().is_some_and(|t| t.ok == Some(false)) {
                    tl.turn_error = Some(UNFINISHED.into());
                }
                app.kids.turns.insert(id, turns);
                app.sync_kid_list();
                cx.notify();
            }
        });
    }

    /// The sub-thread the side panel shows.
    pub(crate) fn kid_in_panel(&self) -> Option<&Thread> {
        let id = self.kids.panel.as_ref()?;
        self.kid_threads().into_iter().find(|t| &t.id == id)
    }

    /// The side panel is open on this sub-thread's chat.
    pub(crate) fn kid_beside(&self, id: &ThreadId) -> bool {
        self.settings.details_open
            && self.settings.panel_tab == PanelTab::Thread
            && self.kids.panel.as_ref() == Some(id)
    }

    /// Bring the panel's list in line with its sub-thread's rows.
    pub(crate) fn sync_kid_list(&self) {
        let rows = self.kid_in_panel().and_then(|t| {
            let tl = self.kids.tl.get(&t.id)?;
            let last = t.status == ThreadStatus::Working || tl.turn_error.is_some();
            Some(tl.items.len() + usize::from(tl.live.is_some()) + usize::from(last))
        });
        let (old, new) = (self.kids.list.item_count(), rows.unwrap_or(0));
        let keep = old.min(new);
        if old != new {
            self.kids.list.splice(keep..old, new - keep);
        }
    }

    /// Show a sub-thread's chat in the side panel, beside its parent.
    pub(crate) fn open_kid_panel(
        &mut self,
        id: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.kids.inputs.contains_key(&id) {
            let to = MessageTo::Thread(id.clone());
            let left = self.unsent.texts.remove(&to);
            let (typed, comments) = split(&left.map(|u| u.text).unwrap_or_default());
            self.review.put(&to, comments);
            let side = (self.threads.iter()).any(|t| t.id == id && crate::flow::is_side(t));
            let says = match side {
                true => "Ask on in this side chat",
                false => "Message this sub-thread",
            };
            let input = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(1, 6)
                    .placeholder(says)
                    .submit_on_enter(true)
                    .default_value(typed)
            });
            cx.subscribe_in(
                &input,
                window,
                move |app, _, ev: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter {
                        shift: false,
                        secondary,
                    } = ev
                    {
                        app.send_typed(&to, *secondary, window, cx);
                    }
                },
            )
            .detach();
            self.kids.inputs.insert(id.clone(), input);
        }
        self.kids.panel = Some(id);
        self.kids.list.reset(0);
        self.sync_kid_list();
        self.kids.list.set_follow_mode(FollowMode::Tail);
        self.set_panel_tab(PanelTab::Thread, window, cx);
    }

    /// The side panel's sub-thread tab: its chat, then a box to message it.
    pub(crate) fn render_kid_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let Some(t) = self.kid_in_panel() else {
            return div().into_any_element();
        };
        let more = self.kids.tl.get(&t.id).is_some_and(|tl| tl.more);
        let queued = self.render_queued(&t.id, cx);
        div()
            .flex()
            .flex_col()
            .size_full()
            .when(more, |d| {
                d.child(
                    div()
                        .flex_none()
                        .px_4()
                        .pt_3()
                        .text_size(px(crate::theme::text::SM))
                        .text_color(pal.muted_fg)
                        .child("Earlier messages are in the sub-thread"),
                )
            })
            .child(
                list(
                    self.kids.list.clone(),
                    cx.processor(|app: &mut Self, ix: usize, _, cx| app.render_kid_row(ix, cx)),
                )
                .flex_1()
                .min_h_0()
                .pt_4(),
            )
            .children(queued.map(|q| q.flex_none().px_3().pt_2()))
            .when_some(self.kids.inputs.get(&t.id).cloned(), |d, input| {
                let to = MessageTo::Thread(t.id.clone());
                let area = self.paste_area(Some(to.clone()), Textarea::new(&input), cx);
                let card = div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .p_3()
                    .children(self.render_comment_editor(&to, cx))
                    .children(self.render_chips(&to, cx))
                    .children(self.render_comments(&to, cx))
                    .child(area);
                d.child(self.drop_area(Some(to), card, cx))
            })
            .into_any_element()
    }

    /// The card of the sub-thread with this row key.
    pub(crate) fn render_kid(&self, key: u64, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let Some(t) = self
            .kid_threads()
            .into_iter()
            .find(|t| hash(&t.id.0) == key)
        else {
            return div().into_any_element();
        };
        let tl = self.kids.tl.get(&t.id);
        let needs = t.status == ThreadStatus::NeedsYou;
        let root = self.thread_dir(t);
        let ask = tl.and_then(|tl| tl.first_approval()).filter(|_| needs);
        // Who asks further down, and how many do.
        let (below, below_n) = self.below_kid(&t.id);
        // Asked here, unless its chat beside this one asks it already.
        let (ask, beside) = match ask {
            Some(a) if self.kid_beside(&t.id) => (None, Some(a)),
            a => (a, None),
        };
        let step = |tool: &ToolItem| {
            describe(&tool.name, &tool.summary, &tool.input_json, &root, &|id| {
                self.thread_label(id)
            })
        };
        let (state, question) = match (t.status, tl) {
            (ThreadStatus::NeedsYou, _) => {
                let asks = beside.map_or_else(String::new, |a| match a.questions.first() {
                    Some(q) => one_line(&q.question),
                    None => one_line(&shorten(&a.summary, &root)),
                });
                (asks, String::new())
            }
            (status, Some(tl)) => result_line(tl, status == ThreadStatus::Working, |tool| {
                let d = step(tool);
                let verb = tool.ok.map_or(d.verb_run, |ok| ended_verb(d.verb, ok));
                format!("{verb} {}", d.target)
            }),
            (_, None) => Default::default(),
        };
        let said = !state.is_empty() || !question.is_empty();
        let asked = tl.and_then(prompt).map(|p| format!("Asked: {p}"));
        let words: Vec<_> = tl
            .map_or_else(Vec::new, work)
            .into_iter()
            .map(step)
            .collect();
        let steps: Vec<_> = words.iter().map(|d| (d.icon, d.target.as_str())).collect();
        let done = run_summary(&steps);
        let turns = self.kids.turns.get(&t.id).map_or(&[][..], Vec::as_slice);
        let mut when = turn_label(turns, t.status != ThreadStatus::Idle, now_ms());
        let side = crate::flow::is_side(t);
        if side {
            let more = if when.is_empty() { "" } else { " \u{b7} " };
            when = format!("{}{more}{when}", crate::flow::side_label(t));
        }
        let failed = t.status == ThreadStatus::Idle && tl.is_some_and(|tl| tl.turn_error.is_some());
        let lead = match t.status {
            ThreadStatus::Working | ThreadStatus::Idle if below_n > 0 => {
                crate::below::ring(&pal).into_any_element()
            }
            ThreadStatus::Working => spinner(&pal, 13.),
            ThreadStatus::NeedsYou => div()
                .flex_none()
                .size(px(8.))
                .rounded_full()
                .bg(pal.warning)
                .into_any_element(),
            ThreadStatus::Idle => {
                let ok = turns.last().is_some_and(|t| t.ok == Some(true));
                let (name, color) = if failed {
                    ("circle-x", pal.error_fg)
                } else if !said && !ok {
                    ("circle", pal.muted_fg)
                } else {
                    ("circle-check", pal.success_fg)
                };
                glyph(name, 14., color).into_any_element()
            }
        };
        let (go, beside) = (t.id.clone(), t.id.clone());
        let header = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(36.))
            .px_3()
            .child(lead)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(t.title.clone()),
            )
            .child(div().flex_1())
            .when(!when.is_empty(), |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(px(crate::theme::text::SM))
                        .text_color(pal.muted_fg)
                        .child(when),
                )
            })
            .child(
                Button::new(("kid-open", key as usize))
                    .icon(icon("maximize-2"))
                    .ghost()
                    .xsmall()
                    .tooltip(if side {
                        "Open side chat"
                    } else {
                        "Open sub-thread"
                    })
                    .on_click(cx.listener(move |app, _, window, cx| {
                        cx.stop_propagation();
                        app.open_thread(go.clone(), window, cx)
                    })),
            );
        div()
            .id(("kid", key as usize))
            .flex()
            .flex_col()
            .rounded(px(10.))
            .border_1()
            // What it asks has its own amber box.
            .border_color(if needs && ask.is_none() {
                pal.warning
            } else {
                pal.border
            })
            .cursor_pointer()
            .on_click(
                cx.listener(move |app, _, window, cx| {
                    app.open_kid_panel(beside.clone(), window, cx)
                }),
            )
            .child(header)
            .when(asked.is_some() || !done.is_empty() || said, |d| {
                let muted = |text: String| div().truncate().text_color(pal.muted_fg).child(text);
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .px_3()
                        .pb(px(10.))
                        .text_size(px(crate::theme::text::SM))
                        .children(asked.map(muted))
                        .children((!done.is_empty()).then(|| muted(done)))
                        .when(!state.is_empty(), |d| {
                            // A reply gets three lines, shared with its closing question,
                            // which has its own so it is never what gets cut. A step or a
                            // reason gets one.
                            let lines = match () {
                                _ if t.status != ThreadStatus::Idle || failed => 1,
                                _ if question.is_empty() => 3,
                                _ if question.len() <= 60 => 2,
                                _ => 1,
                            };
                            d.child(
                                clamped(state, lines).when(failed, |d| d.text_color(pal.error_fg)),
                            )
                        })
                        .when(!question.is_empty(), |d| {
                            let lines = if question.len() <= 60 { 1 } else { 2 };
                            d.child(clamped(question, lines))
                        }),
                )
            })
            .children(self.render_pull_line(t, key, cx))
            .when_some(ask, |d, a| {
                d.child(
                    div()
                        .id(("kid-ask", key as usize))
                        .px_3()
                        .py(px(10.))
                        .border_t_1()
                        .border_color(pal.border)
                        .cursor_default()
                        // Answering is not a request to open the chat.
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(self.render_approval(a, Some(t), cx)),
                )
            })
            .when_some(below, |d, who| {
                let under = t.id.clone();
                d.child(
                    div()
                        .id(("kid-below", key as usize))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .h(px(36.))
                        .px_3()
                        .border_t_1()
                        .border_color(pal.border)
                        .cursor_default()
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .flex_none()
                                .size(px(8.))
                                .rounded_full()
                                .bg(pal.warning_fg),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(who),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_color(pal.muted_fg)
                                .child(match below_n {
                                    0 | 1 => "needs you".to_owned(),
                                    n => format!("and {} more need you", n - 1),
                                }),
                        )
                        .child(div().flex_1())
                        .child(
                            Button::new(("kid-answer", key as usize))
                                .label("Answer")
                                .ghost()
                                .xsmall()
                                .text_color(pal.primary)
                                .on_click(cx.listener(move |app, _, _, cx| {
                                    cx.stop_propagation();
                                    app.show_first(&under, cx);
                                })),
                        ),
                )
            })
            .into_any_element()
    }

    /// One row of the panel's chat.
    fn render_kid_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let Some((t, tl)) = self
            .kid_in_panel()
            .and_then(|t| Some((t, self.kids.tl.get(&t.id)?)))
        else {
            return div().into_any_element();
        };
        // The chat it was started from is beside this one, and an allowed step is right here.
        let implied = match tl.items.get(ix) {
            Some(Item::Msg {
                role: Role::System,
                text,
                ..
            }) => ["Started from \u{201c}", "Side chat about \u{201c}"]
                .iter()
                .any(|s| text.starts_with(s)),
            _ => tl.asked(ix) || tl.allowed(ix),
        };
        if implied {
            return div().into_any_element();
        }
        let small = px(crate::theme::text::SM);
        let row = match (tl.items.get(ix), &tl.live) {
            (None, Some(live)) if ix == tl.items.len() => self
                .chat_markdown("kidp-live", &live.text, &pal, cx)
                .into_any_element(),
            (None, _) => match &tl.turn_error {
                Some(e) => div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(small)
                    .text_color(pal.error_fg)
                    .child(glyph("circle-x", 13., pal.error_fg))
                    .child(div().min_w_0().child(error_text(e)))
                    .into_any_element(),
                None => div().flex().child(spinner(&pal, 14.)).into_any_element(),
            },
            (
                Some(Item::Msg {
                    role,
                    text,
                    at,
                    key,
                    prepared,
                    ..
                }),
                _,
            ) if *role == Role::User => {
                if let Some(report) = ChildReport::parse(text) {
                    let state = format!("kid-report-{}-{key}", t.id.0);
                    return div()
                        .pb(px(10.))
                        .child(self.render_report(state, None, report, prepared, *at, false, cx))
                        .into_any_element();
                }
                let (files, text) = bunshn_protocol::split_attachments(text);
                div()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(px(4.))
                    .when(!files.is_empty(), |d| {
                        d.child(self.render_sent_files(&files, cx))
                    })
                    .when(!text.is_empty(), |d| {
                        d.child(
                            div()
                                .max_w(relative(0.85))
                                .px_3()
                                .py(px(6.))
                                .rounded(px(12.))
                                .bg(pal.message_surface)
                                .children(crate::review::said(&text, &pal, |parts| {
                                    parts.iter().map(|p| p.clone().into_any_element()).collect()
                                })),
                        )
                    })
                    .into_any_element()
            }
            (
                Some(Item::Msg {
                    role, text, key, ..
                }),
                _,
            ) if *role == Role::Assistant => self
                .chat_markdown(&format!("kidp-{key}"), text, &pal, cx)
                .into_any_element(),
            (Some(Item::Msg { text, .. }), _) => div()
                .text_size(small)
                .text_color(pal.muted_fg)
                .child(text.clone())
                .into_any_element(),
            (Some(Item::HandedOver { info, .. }), _) => self.render_handed_over(&t.id, info, cx),
            (Some(Item::Note { card, .. }), _) => self.render_note(&t.id, card, cx),
            (Some(Item::Tool(tool)), _) => {
                let d = describe(
                    &tool.name,
                    &tool.summary,
                    &tool.input_json,
                    &self.thread_dir(t),
                    &|id| self.thread_label(id),
                );
                let failed = tool.ok == Some(false);
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(22.))
                    .text_size(small)
                    .text_color(pal.muted_fg)
                    .child(glyph(
                        if failed { "circle-x" } else { d.icon },
                        13.,
                        if failed { pal.error_fg } else { pal.muted_fg },
                    ))
                    .child(
                        div()
                            .flex_none()
                            .child(tool.ok.map_or(d.verb_run, |ok| ended_verb(d.verb, ok))),
                    )
                    .child(mono(d.target, 12.).min_w_0().truncate())
                    .into_any_element()
            }
            (Some(Item::Approval(a)), _) => self.render_approval(a, Some(t), cx),
        };
        self.chat_row().pb(px(8.)).child(row).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{Event, Role, ThreadId, TurnId};

    use bunshn_protocol::{Message, Timeline, TurnInfo};

    use super::{TimelineState, placed_at, prompt, reply_parts, result_line, turn_label, work};

    #[core::prelude::v1::test]
    fn the_card_shows_only_the_latest_turn() {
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
            let line = result_line(&tl, working, |t| {
                let verb = if t.ok.is_none() { "Running" } else { "Ran" };
                format!("{verb} {}", t.summary)
            });
            let steps: Vec<_> = work(&tl).iter().map(|t| t.call_id.clone()).collect();
            (prompt(&tl).unwrap_or_default(), steps.join(" "), line.0)
        };
        let all = |p: &str, s: &str, l: &str| (p.to_owned(), s.to_owned(), l.to_owned());
        assert_eq!(
            after(vec![say(Role::User, "Do\nit")], true),
            all("Do it", "", "")
        );
        // Two calls at once: the one still running counts, not the latest.
        let two = vec![start("a"), start("b"), finish("b")];
        assert_eq!(after(two, true), all("Do it", "b", "Running a"));
        assert_eq!(after(vec![finish("a")], true), all("Do it", "a b", "Ran b"));
        let reply = say(Role::Assistant, "## Done\n\n- all **good**\n```\nx\n```");
        assert_eq!(after(vec![reply, end(true)], false).2, "Done all good");
        // The next turn has none of the last one's work or reply.
        let next = vec![say(Role::User, "More")];
        assert_eq!(after(next.clone(), true), all("More", "", ""));
        assert_eq!(after(next, false), all("More", "", ""));
        // A turn that broke off mid-call says so, and its open call does not count later.
        let broken = vec![start("c"), end(false)];
        assert_eq!(
            after(broken, false),
            all("More", "", "Turn failed: no credit")
        );
        assert_eq!(
            after(vec![say(Role::User, "Again")], true),
            all("Again", "", "")
        );
    }

    #[core::prelude::v1::test]
    fn a_turn_cut_by_the_page_has_no_prompt_or_work() {
        let msg = Message {
            id: 7,
            thread_id: ThreadId("t".into()),
            role: Role::Assistant,
            text: "Half".into(),
            created_at: 0,
            message_id: None,
        };
        let page = Timeline {
            messages: vec![msg],
            ..Timeline::default()
        };
        let tl = TimelineState::from_page(page, true, 1);
        assert_eq!((prompt(&tl), work(&tl).len()), (None, 0));
        assert_eq!(result_line(&tl, false, |_| String::new()).0, "Half");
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

    #[core::prelude::v1::test]
    fn number_time_and_place_are_the_latest_turns() {
        let turn = |started_at, finished_at| TurnInfo {
            turn_id: TurnId("u".into()),
            thread_id: ThreadId("t".into()),
            started_at,
            finished_at,
            ok: finished_at.map(|_| true),
            has_checkpoint: false,
            reverted: false,
            files_changed: 0,
            additions: 0,
            deletions: 0,
            usage: None,
        };
        let one = [turn(1_000, Some(41_000))];
        let two = [turn(1_000, Some(41_000)), turn(100_000, None)];
        assert_eq!(turn_label(&one, false, 0), "40s");
        assert_eq!(turn_label(&two, true, 172_000), "Turn 2 \u{b7} 1m 12s");
        // Not known: an ended turn with no end, and nothing at all.
        assert_eq!(turn_label(&two, false, 172_000), "Turn 2");
        assert_eq!(turn_label(&[], true, 172_000), "");
        assert_eq!(placed_at(500, &[]), 500);
        assert_eq!(placed_at(500, &one), 500);
        assert_eq!(placed_at(500, &two), 100_000);
    }
}
