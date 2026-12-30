//! Sub-threads in their parent's chat: where their rows go (`workers.rs` draws them), what they
//! ask there, and the chat of one in the side panel.

use std::collections::{HashMap, HashSet};

use bunshn_client::review::split;
use bunshn_client::words::{UNFINISHED, describe, ended_verb, error_text, one_line};
use bunshn_client::workers::{Load, State, Worker, busy_deeper, is_helper};
use bunshn_protocol::{
    MessageTo, Request, Response, Role, Thread, ThreadId, ThreadStatus, TurnInfo,
};
use gpui_kit::component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{InputEvent, Textarea, TextareaState},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::cards::{glyph, mono};
use crate::reports::{Latest, placed};
use crate::settings::PanelTab;
use crate::sidebar::spinner;
use crate::theme::{Palette, palette};
use crate::timeline::{ApprovalItem, Item, Kid, TimelineState, ToolItem, hash};
use crate::windows::KeepWindow as _;
use crate::{BunshnApp, TIMELINE_PAGE};

/// The selected thread's sub-threads as the chat shows them.
pub(crate) struct Kids {
    /// Each child's loaded chat, kept current by its events.
    pub tl: HashMap<ThreadId, TimelineState>,
    /// Of these `tl` has the last reply only, or that is asked for (`Load::Reply`).
    pub brief: HashSet<ThreadId>,
    /// Each child's turns: how many, and when the latest ran.
    pub turns: HashMap<ThreadId, Vec<TurnInfo>>,
    /// The sub-thread shown in the side panel.
    pub panel: Option<ThreadId>,
    /// The helper shown there instead, and how many were opened.
    pub helper: Option<crate::helpers::Pane>,
    pub opened: u64,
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
            brief: HashSet::new(),
            turns: HashMap::new(),
            panel: None,
            helper: None,
            opened: 0,
            inputs: HashMap::new(),
            list: ListState::new(0, ListAlignment::Top, px(600.)),
        }
    }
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

    /// The same, as the chat places them: in the order their latest turns began. One that has
    /// `reported` since has no row.
    pub(crate) fn kid_cards(&self, reported: &Latest) -> Vec<Kid<'_>> {
        let mut kids: Vec<_> = self
            .kid_threads()
            .into_iter()
            .map(|t| {
                let turns = self.kids.turns.get(&t.id).map_or(&[][..], Vec::as_slice);
                let last = reported.get(&hash(&t.id.0)).map(|(_, at)| *at);
                let (at, row) = placed(t, turns, self.kid_questions(t), last);
                Kid {
                    id: &t.id.0,
                    at,
                    title: &t.title,
                    row,
                }
            })
            .collect();
        kids.sort_by_key(|k| k.at);
        kids
    }

    /// Ask for the chat of each sub-thread as far as it is needed and not here yet: of a settled
    /// one its last reply, until it is opened or works again. Those deeper down show only on the
    /// working line and in the Work card, while they work or ask.
    // shortcut: a sub-thread shows its newest page only; page back like the main chat if people
    // read long sub-threads in the panel.
    pub(crate) fn load_kids(&mut self, cx: &mut Context<Self>) {
        let due = |t: &Thread| {
            let has = match self.kids.brief.contains(&t.id) {
                true => Load::Reply,
                false => Load::Page,
            };
            let has = self.kids.tl.contains_key(&t.id).then_some(has);
            let load = Load::due(t, self.kids.panel.as_ref() == Some(&t.id), has)?;
            Some((t.id.clone(), load))
        };
        let top = self.selected_thread();
        let deeper = top.map(|t| busy_deeper(t, &self.threads));
        let all = self.kid_threads().into_iter();
        let all = all.chain(deeper.into_iter().flatten());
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
                    let old = app.kids.tl.remove(&id);
                    // The page does not say it, and its turns are known already.
                    tl.turn_error = old.and_then(|old| old.turn_error);
                    app.kids.tl.insert(id.clone(), tl);
                    if app.kids.panel.as_ref() == Some(&id) {
                        // Its rows are not those of the reply alone.
                        app.kids.list.reset(0);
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

    /// The sub-thread the side panel shows.
    pub(crate) fn kid_in_panel(&self) -> Option<&Thread> {
        let id = self.kids.panel.as_ref()?;
        self.kid_threads().into_iter().find(|t| &t.id == id)
    }

    /// The side panel is open on this sub-thread's chat.
    pub(crate) fn kid_beside(&self, id: &ThreadId) -> bool {
        self.settings.places.on_show(PanelTab::Thread) && self.kids.panel.as_ref() == Some(id)
    }

    /// Bring the panel's list in line with its sub-thread's rows.
    pub(crate) fn sync_kid_list(&self) {
        let helper = self.helper_shown().map(|(p, _)| {
            let ended = |w: Worker| w.state == State::Done;
            p.tl.items.len() + usize::from(!self.helper_state().is_some_and(ended))
        });
        let rows = helper.or_else(|| {
            let t = self.kid_in_panel()?;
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
        if !self.in_main_window(window) {
            return self.show_in_main(window, cx, |app, window, cx| {
                app.open_kid_panel(id, window, cx)
            });
        }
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
            cx.subscribe_at(
                &input,
                window,
                move |app, _, ev: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter {
                        shift: false,
                        secondary,
                    } = ev
                        // Else it is meant for what is shown large.
                        && !app.viewer_over(window.window_handle())
                    {
                        app.send_typed(&to, *secondary, window, cx);
                    }
                },
            )
            .detach();
            self.kids.inputs.insert(id.clone(), input);
        }
        self.kids.panel = Some(id);
        self.kids.helper = None;
        self.kids.list.reset(0);
        self.load_kids(cx);
        self.kids.list.set_follow_mode(FollowMode::Tail);
        self.set_panel_tab(PanelTab::Thread, window, cx);
    }

    /// The side panel's sub-thread tab: its chat, then a box to message it. Of a helper, its
    /// steps and messages alone.
    pub(crate) fn render_kid_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let helper = self.helper_shown();
        let Some(t) = helper.map(|(_, t)| t).or_else(|| self.kid_in_panel()) else {
            return div().into_any_element();
        };
        let earlier = match helper {
            Some((p, _)) => p.open.cut.then_some("Earlier steps are not kept"),
            None => {
                let more = self.kids.tl.get(&t.id).is_some_and(|tl| tl.more);
                more.then_some("Earlier messages are in the sub-thread")
            }
        };
        let queued = match helper {
            Some(_) => None,
            None => self.render_queued(&t.id, cx),
        };
        let input = self.kids.inputs.get(&t.id).filter(|_| helper.is_none());
        div()
            .flex()
            .flex_col()
            .size_full()
            .when_some(earlier, |d, earlier| {
                d.child(
                    div()
                        .flex_none()
                        .px_4()
                        .pt_3()
                        .text_size(px(crate::theme::text::SM))
                        .text_color(pal.muted_fg)
                        .child(earlier),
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
            .when_some(input.cloned(), |d, input| {
                let to = MessageTo::Thread(t.id.clone());
                let area = self.paste_area(Some(to.clone()), Textarea::new(&input), cx);
                let card = div()
                    .debug_selector(|| "kid-box".into())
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

    /// What a thread under the open one asks, unless its chat beside this one asks it already.
    pub(crate) fn kid_ask(&self, t: &Thread) -> Option<&ApprovalItem> {
        let needs = t.status == ThreadStatus::NeedsYou && !self.kid_beside(&t.id);
        let tl = self.kids.tl.get(&t.id).filter(|_| needs)?;
        tl.first_approval()
    }

    /// The line under a thread's row that says who asks further down, with the way to answer.
    pub(crate) fn kid_below(&self, t: &Thread, key: u64, cx: &mut Context<Self>) -> Option<Div> {
        let pal = palette(cx);
        let (who, below_n) = self.below_kid(&t.id);
        let (who, under) = (who?, t.id.clone());
        let more = match below_n {
            0 | 1 => "needs you".to_owned(),
            n => format!("and {} more need you", n - 1),
        };
        let answer = Button::new(("kid-answer", key as usize))
            .label("Answer")
            .ghost()
            .xsmall()
            .text_color(pal.primary)
            .on_click(cx.listener(move |app, _, _, cx| app.show_first(&under, cx)));
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(32.))
                .pl(px(36.))
                .pr_3()
                .child(crate::workers::dot(pal.warning_fg))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .child(who),
                )
                .child(div().flex_none().text_color(pal.muted_fg).child(more))
                .child(div().flex_1())
                .child(answer),
        )
    }

    /// The last row of a helper: the spinner while its call runs, why it ended if not well.
    fn render_helper_end(&self, pal: &Palette) -> AnyElement {
        let small = px(crate::theme::text::SM);
        match self.helper_state() {
            Some(w) if w.state == State::Working => {
                div().flex().child(spinner(pal, 14.)).into_any_element()
            }
            Some(w) if w.state == State::Stopped => div()
                .text_size(small)
                .text_color(pal.muted_fg)
                .child(w.line)
                .into_any_element(),
            Some(w) if w.state == State::Failed => div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(small)
                .text_color(pal.error_fg)
                .child(glyph("circle-x", 13., pal.error_fg))
                .child(div().min_w_0().child(w.line))
                .into_any_element(),
            _ => div().into_any_element(),
        }
    }

    /// One row of the panel's chat.
    fn render_kid_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let helper = self.helper_shown();
        let kid = || {
            let t = self.kid_in_panel()?;
            Some((t, self.kids.tl.get(&t.id)?))
        };
        let Some((t, tl)) = helper.map(|(p, t)| (t, &p.tl)).or_else(kid) else {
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
                .chat_markdown("kidp-live", &live.text, None, &pal, cx)
                .into_any_element(),
            (None, _) if helper.is_some() => self.render_helper_end(&pal),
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
                    role, text, key, ..
                }),
                _,
            ) if *role == Role::User => {
                // A helper's words are text: no report card, no files.
                if let Some(item) = tl.items.get(ix).filter(|_| helper.is_none())
                    && let Some(report) = item.report()
                {
                    let mut all = tl.items.iter().rev();
                    let last = all.find(|i| i.report().is_some_and(|r| r.kid == report.kid));
                    let last = last.is_some_and(|i| i.key() == *key);
                    let card = self.render_report(item, report, last, true, cx);
                    return self.chat_row().pb(px(10.)).child(card).into_any_element();
                }
                let (files, text) = match helper {
                    Some(_) => (Vec::new(), text.as_str().into()),
                    None => bunshn_protocol::split_attachments(text),
                };
                div()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(px(4.))
                    .when(!files.is_empty(), |d| {
                        d.child(self.render_sent_files(&t.id, &files, cx))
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
                    role,
                    text,
                    key,
                    id,
                    ..
                }),
                _,
            ) if *role == Role::Assistant => {
                // A helper's rows are built anew with each answer, so not by their keys.
                let md = match helper {
                    Some((p, _)) => format!(
                        "helper-{}-{}-{}",
                        t.id.0,
                        p.open.call_id,
                        id.unwrap_or_default()
                    ),
                    None => format!("kidp-{key}"),
                };
                self.chat_markdown(&md, text, Some(&t.id), &pal, cx)
                    .into_any_element()
            }
            (
                Some(Item::Msg {
                    passed: Some(p),
                    key,
                    ..
                }),
                _,
            ) => p.render(*key, &pal),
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
                let line = div()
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
                    .child(mono(d.target, 12.).min_w_0().truncate());
                if is_helper(&tool.name) && self.helpers.opens(&t.id, &tool.call_id) {
                    let (thread, call) = (t.id.clone(), tool.call_id.clone());
                    line.id(("helper-step", ix))
                        .debug_selector(|| "helper-step".into())
                        .cursor_pointer()
                        .hover(|s| s.bg(pal.card))
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.open_helper(thread.clone(), call.clone(), window, cx)
                        }))
                        .into_any_element()
                } else {
                    line.into_any_element()
                }
            }
            (Some(Item::Approval(a)), _) => self.render_approval(a, Some(t), cx),
        };
        self.chat_row().pb(px(8.)).child(row).into_any_element()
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
