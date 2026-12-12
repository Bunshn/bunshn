//! Timeline model (messages, tool calls, approvals, streaming text) and its rendering.

use std::{path::Path, rc::Rc};

use bunshn_protocol::{
    ApprovalDecision, ApprovalId, Event, PlanEntry, Question, Role, Timeline, TurnInfo,
};
use gpui_kit::component::{
    Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    clipboard::Clipboard,
    input::InputState,
    text::{TextView, TextViewStyle},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::image_gallery::{MessageCache, Visibility};
use crate::sidebar::icon;
use crate::theme::{self, palette};

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

pub struct ToolItem {
    pub call_id: String,
    pub name: String,
    pub summary: String,
    pub input_json: String,
    pub ok: Option<bool>,
    pub output: Option<String>,
    pub expanded: bool,
    /// Show the whole output excerpt instead of its first lines.
    pub show_all: bool,
    /// Unix milliseconds (server clock for history, local clock for live events).
    pub started_at: i64,
    pub finished_at: Option<i64>,
}

pub struct ApprovalItem {
    pub id: ApprovalId,
    pub call_id: Option<String>,
    pub tool_name: String,
    pub summary: String,
    pub input_json: String,
    pub resolved: Option<ApprovalDecision>,
    /// The agent's questions; empty for a tool approval.
    pub questions: Vec<Question>,
    /// Picked option labels, per question.
    pub picks: Vec<Vec<String>>,
    /// "Other" text field per question that allows one; made on first render.
    pub other: Vec<Option<Entity<InputState>>>,
}

impl ApprovalItem {
    fn new(
        id: ApprovalId,
        call_id: Option<String>,
        tool_name: String,
        summary: String,
        input_json: String,
    ) -> Self {
        Self {
            id,
            call_id,
            tool_name,
            summary,
            input_json,
            resolved: None,
            questions: Vec::new(),
            picks: Vec::new(),
            other: Vec::new(),
        }
    }

    fn ask(&mut self, questions: Vec<Question>) {
        self.picks = vec![Vec::new(); questions.len()];
        self.questions = questions;
    }

    /// One answer list per question: the picks, then any typed "Other" text (which replaces
    /// the pick of a single-choice question).
    pub fn answers(&self, cx: &App) -> Vec<Vec<String>> {
        self.questions
            .iter()
            .enumerate()
            .map(|(i, q)| {
                let mut a = self.picks.get(i).cloned().unwrap_or_default();
                let typed = self
                    .other
                    .get(i)
                    .and_then(Option::as_ref)
                    .map(|e| e.read(cx).value().trim().to_owned())
                    .unwrap_or_default();
                if !typed.is_empty() {
                    if !q.multi_select {
                        a.clear();
                    }
                    a.push(typed);
                }
                a
            })
            .collect()
    }
}

pub enum Item {
    Msg {
        role: Role,
        text: String,
        at: i64,
        prepared: MessageCache,
    },
    Tool(ToolItem),
    Approval(ApprovalItem),
}

impl Item {
    fn message(role: Role, text: String, at: i64) -> Self {
        Self::Msg {
            role,
            text,
            at,
            prepared: MessageCache::default(),
        }
    }
}

/// A streaming assistant message that its final `MessageAppended` will replace.
pub struct Live {
    pub message_id: String,
    pub text: String,
}

/// One stretch of live reasoning, drawn as a collapsible row before item `at`.
/// Reasoning is not stored, so these are gone after a reload.
pub struct Thinking {
    pub at: usize,
    pub text: String,
    pub started: i64,
    /// Set when text, a tool or the turn end follows it.
    pub ended: Option<i64>,
    pub open: bool,
}

#[derive(Default)]
pub struct TimelineState {
    pub items: Vec<Item>,
    pub live: Option<Live>,
    pub thinking: Vec<Thinking>,
    /// Set when the last turn failed; cleared when the next one starts.
    pub turn_error: Option<String>,
    /// The agent's latest plan.
    pub plan: Option<Vec<PlanEntry>>,
    /// Item index where the plan was first emitted (live, or from the server's record of the
    /// message it followed). `None` renders it at the end.
    pub plan_at: Option<usize>,
    /// Work-log groups the user toggled, by first call id (default: open while a call runs).
    pub group_open: std::collections::HashMap<String, bool>,
    /// Older messages exist on the server; `first_id` (the oldest loaded) is the cursor for them.
    pub more: bool,
    pub first_id: Option<i64>,
    /// User messages before the loaded ones, so turns still pair with user messages by order.
    pub users_before: usize,
}

fn place(st: &mut TimelineState, t: &Timeline, placed: &mut [bool], after: i64) {
    for (i, c) in t.tool_calls.iter().enumerate() {
        if !placed[i] && c.after_message_id == after {
            placed[i] = true;
            st.items.push(Item::Tool(ToolItem {
                call_id: c.call_id.clone(),
                name: c.name.clone(),
                summary: c.input_summary.clone(),
                input_json: c.input_json.clone(),
                ok: c.ok,
                output: c.output_excerpt.clone(),
                expanded: false,
                show_all: false,
                started_at: c.started_at,
                finished_at: c.finished_at,
            }));
        }
    }
}

impl TimelineState {
    /// Place tool calls after the message whose id equals `after_message_id`, in list order;
    /// pending approvals follow their tool call.
    pub fn from_timeline(t: Timeline) -> Self {
        let mut st = Self::default();
        let mut placed = vec![false; t.tool_calls.len()];
        if t.plan_after_message_id == Some(0) {
            st.plan_at = Some(0);
        }
        place(&mut st, &t, &mut placed, 0);
        for m in &t.messages {
            st.items
                .push(Item::message(m.role, m.text.clone(), m.created_at));
            // The plan comes straight after the message it first followed, ahead of the work
            // (agents send their plan before acting on it).
            if t.plan_after_message_id == Some(m.id) {
                st.plan_at = Some(st.items.len());
            }
            place(&mut st, &t, &mut placed, m.id);
        }
        // Calls placed after a message that no longer exists go last.
        for i in 0..placed.len() {
            if !placed[i] {
                place(&mut st, &t, &mut placed, t.tool_calls[i].after_message_id);
            }
        }
        for a in t.approvals {
            let mut item = ApprovalItem::new(
                a.approval_id,
                a.call_id,
                a.tool_name,
                a.input_summary,
                a.input_json,
            );
            item.ask(a.questions);
            st.add_approval(item);
        }
        st.plan = t.plan;
        st
    }

    /// The newest page of a thread (or an older one, for [`Self::prepend`]).
    pub fn from_page(t: Timeline, more: bool, users_before: u32) -> Self {
        let first_id = t.messages.first().map(|m| m.id);
        let plan_after = t.plan_after_message_id;
        let mut st = Self::from_timeline(t);
        st.more = more;
        st.first_id = first_id;
        st.users_before = users_before as usize;
        // The plan followed a message not loaded yet: show it at the top until it is.
        if more && st.plan_at.is_none() && plan_after.zip(first_id).is_some_and(|(p, f)| p < f) {
            st.plan_at = Some(0);
        }
        st
    }

    /// Put an older page in front of what is loaded.
    pub fn prepend(&mut self, page: Timeline, more: bool, users_before: u32) {
        let plan_after = page.plan_after_message_id;
        let old_first = self.first_id;
        let page = Timeline {
            approvals: Vec::new(),
            ..page
        };
        let mut earlier = Self::from_page(page, more, users_before);
        let n = earlier.items.len();
        self.plan_at = if plan_after.zip(old_first).is_some_and(|(p, f)| p < f) {
            earlier.plan_at
        } else {
            self.plan_at.map(|i| i + n)
        };
        for t in &mut self.thinking {
            t.at += n;
        }
        earlier.items.append(&mut self.items);
        self.items = earlier.items;
        self.more = more;
        self.first_id = earlier.first_id.or(old_first);
        self.users_before = earlier.users_before;
    }

    fn add_approval(&mut self, a: ApprovalItem) {
        let at = a.call_id.as_ref().and_then(|id| {
            self.items
                .iter()
                .position(|i| matches!(i, Item::Tool(t) if &t.call_id == id))
        });
        match at {
            Some(ix) => self.items.insert(ix + 1, Item::Approval(a)),
            None => self.items.push(Item::Approval(a)),
        }
    }

    /// The latest loaded user prompt (what a failed turn ran).
    pub fn last_prompt(&self) -> Option<&str> {
        self.items.iter().rev().find_map(|i| match i {
            Item::Msg {
                role: Role::User,
                text,
                ..
            } => Some(text.as_str()),
            _ => None,
        })
    }

    pub fn pending_approval(&self) -> Option<&ApprovalItem> {
        self.items.iter().rev().find_map(|i| match i {
            Item::Approval(a) if a.resolved.is_none() => Some(a),
            _ => None,
        })
    }

    pub fn reasoning(&mut self, text: &str) {
        match self.thinking.last_mut() {
            Some(t) if t.ended.is_none() => t.text.push_str(text),
            _ => self.thinking.push(Thinking {
                at: self.items.len(),
                text: text.to_owned(),
                started: now_ms(),
                ended: None,
                open: false,
            }),
        }
    }

    fn end_thinking(&mut self) {
        if let Some(t) = self.thinking.last_mut()
            && t.ended.is_none()
        {
            t.ended = Some(now_ms());
        }
    }

    pub fn delta(&mut self, message_id: &str, text: &str) {
        self.end_thinking();
        match &mut self.live {
            Some(l) if l.message_id == message_id => l.text.push_str(text),
            _ => {
                self.live = Some(Live {
                    message_id: message_id.to_owned(),
                    text: text.to_owned(),
                })
            }
        }
    }

    /// Apply a live event for this thread. Returns the token usage of a completed turn.
    pub fn apply(&mut self, ev: Event) {
        if matches!(
            ev,
            Event::MessageAppended { .. }
                | Event::ToolCallStarted { .. }
                | Event::ApprovalRequested { .. }
                | Event::TurnCompleted { .. }
        ) {
            self.end_thinking();
        }
        match ev {
            Event::MessageAppended {
                role,
                text,
                message_id,
                ..
            } => {
                if self
                    .live
                    .as_ref()
                    .is_some_and(|l| message_id.as_ref().is_none_or(|m| m == &l.message_id))
                {
                    self.live = None;
                }
                self.items.push(Item::message(role, text, now_ms()));
            }
            Event::TurnStarted { .. } => self.turn_error = None,
            Event::ToolCallStarted {
                call_id,
                name,
                input_summary,
                input_json,
                ..
            } => self.items.push(Item::Tool(ToolItem {
                call_id,
                name,
                summary: input_summary,
                input_json,
                ok: None,
                output: None,
                expanded: false,
                show_all: false,
                started_at: now_ms(),
                finished_at: None,
            })),
            Event::ToolCallFinished {
                call_id,
                ok,
                output_excerpt,
                ..
            } => {
                for i in &mut self.items {
                    if let Item::Tool(t) = i
                        && t.call_id == call_id
                    {
                        t.ok = Some(ok);
                        t.finished_at = Some(now_ms());
                        t.output = Some(output_excerpt);
                        break;
                    }
                }
            }
            Event::ApprovalRequested {
                approval_id,
                tool_name,
                input_summary,
                input_json,
                call_id,
                ..
            } => self.add_approval(ApprovalItem::new(
                approval_id,
                call_id,
                tool_name,
                input_summary,
                input_json,
            )),
            Event::QuestionAsked {
                approval_id,
                questions,
                ..
            } => {
                for i in &mut self.items {
                    if let Item::Approval(a) = i
                        && a.id == approval_id
                    {
                        a.ask(questions.clone());
                    }
                }
            }
            Event::ApprovalResolved {
                approval_id,
                decision,
                ..
            } => {
                for i in &mut self.items {
                    if let Item::Approval(a) = i
                        && a.id == approval_id
                    {
                        a.resolved = Some(decision);
                    }
                }
            }
            Event::TurnCompleted { ok, error, .. } => {
                self.live = None;
                for t in &mut self.thinking {
                    t.open = false;
                }
                self.turn_error = (!ok).then(|| error.unwrap_or_else(|| "failed".into()));
            }
            Event::PlanUpdated { entries, .. } => {
                if self.plan.is_none() {
                    self.plan_at = Some(self.items.len());
                }
                self.plan = Some(entries);
            }
            _ => {}
        }
    }

    /// When the current turn began: the last user message.
    pub fn working_since(&self) -> Option<i64> {
        self.items.iter().rev().find_map(|i| match i {
            Item::Msg {
                role: Role::User,
                at,
                ..
            } => Some(*at),
            _ => None,
        })
    }
}

fn hash(s: &str) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

fn md_style(pal: &theme::Palette) -> TextViewStyle {
    let code = StyleRefinement::default()
        .bg(pal.code_bg)
        .border_1()
        .border_color(pal.border)
        .rounded(px(8.))
        .px(px(12.))
        .py(px(8.))
        .font_family(theme::mono())
        .text_size(px(theme::code_block_size()));
    TextViewStyle {
        highlight_theme: theme::highlight_theme(),
        ..Default::default()
    }
    .paragraph_gap(rems(0.6))
    .heading_font_size(|level, base| match level {
        1 => base * 1.45,
        2 => base * 1.25,
        3 => base * 1.1,
        _ => base,
    })
    .code_block(code)
}

pub(crate) fn markdown(id: impl Into<ElementId>, text: &str, pal: &theme::Palette) -> TextView {
    let inline = StyleRefinement::default()
        .bg(pal.code_bg)
        .font_family(theme::mono())
        .text_size(px(theme::code_block_size() - 1.));
    TextView::markdown(id, text.to_owned())
        // Chat overrides this with Bunshn's bounded image loader.
        .image_source(|_| ImageSource::from(|_: &mut Window, _: &mut App| None))
        .style(md_style(pal))
        .inline_code_style(inline)
        .code_block_actions(|cb, _, cx| {
            let code = cb.code();
            let pal = palette(cx);
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(px(crate::theme::text::XS))
                .text_color(pal.muted_fg)
                .children(cb.lang().filter(|l| !l.is_empty()).map(|l| div().child(l)))
                .child(
                    Clipboard::new(ElementId::Name(format!("copy-{}", hash(&code)).into()))
                        .value(code)
                        .tooltip("Copy"),
                )
        })
}

/// A message's clock time, shown while the message is hovered (it keeps its space, so nothing
/// shifts).
pub(crate) fn hover_time(at: i64, group: SharedString, pal: &theme::Palette) -> Div {
    div()
        .h(px(16.))
        .text_size(px(crate::theme::text::XS))
        .text_color(pal.muted_fg)
        .opacity(0.)
        .group_hover(group, |s| s.opacity(1.))
        .child(clock_time(at, chrono::Local::now()))
}

/// `14:05` today, `3 Dec 14:05` on other days of this year, else with the year.
pub(crate) fn clock_time(ms: i64, now: chrono::DateTime<chrono::Local>) -> String {
    use chrono::{Datelike as _, TimeZone as _};
    let Some(t) = chrono::Local.timestamp_millis_opt(ms).single() else {
        return String::new();
    };
    if t.date_naive() == now.date_naive() {
        t.format("%H:%M").to_string()
    } else if t.year() == now.year() {
        t.format("%-d %b %H:%M").to_string()
    } else {
        t.format("%-d %b %Y %H:%M").to_string()
    }
}

impl BunshnApp {
    pub(crate) fn render_timeline(&self, working: bool, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let root = self.project_root();
        let image_workspace = self.image_workspace().map(Rc::<Path>::from);
        let items = &self.tl.items;
        let mut children: Vec<AnyElement> = Vec::new();
        let visible_images = Visibility::default();
        let plan = self.tl.plan.as_ref().filter(|p| !p.is_empty());
        let mut plan_done = false;
        // Turn bookkeeping: the k-th user message belongs to the k-th turn. Children added while
        // a reverted turn was current are muted.
        let mut user_n = self.tl.users_before;
        let mut cur: Option<&TurnInfo> = user_n.checked_sub(1).and_then(|i| self.turns.get(i));
        let mut muted: Vec<bool> = Vec::new();
        if self.tl.more {
            children.push(
                div()
                    .flex()
                    .justify_center()
                    .child(
                        Button::new("load-earlier")
                            .ghost()
                            .small()
                            .child("Load earlier messages")
                            .on_click(cx.listener(|app, _, _, cx| app.load_earlier(cx))),
                    )
                    .into_any_element(),
            );
        }
        let mut ix = 0;
        let thinking_at = |ix: usize| self.tl.thinking.iter().any(|t| t.at == ix);
        while ix < items.len() {
            for (i, t) in self
                .tl
                .thinking
                .iter()
                .enumerate()
                .filter(|(_, t)| t.at == ix)
            {
                children.push(self.render_thinking(i, t, cx));
            }
            if let Some(p) = plan
                && !plan_done
                && self.tl.plan_at == Some(ix)
            {
                plan_done = true;
                children.push(self.render_plan(p, working, cx));
            }
            if matches!(items[ix], Item::Tool(_)) {
                let start = ix;
                while matches!(items.get(ix), Some(Item::Tool(_)))
                    && (ix == start || (self.tl.plan_at != Some(ix) && !thinking_at(ix)))
                {
                    ix += 1;
                }
                children.push(self.render_work_group(start..ix, &root, working, cx));
                continue;
            }
            if matches!(
                items[ix],
                Item::Msg {
                    role: Role::User,
                    ..
                }
            ) {
                if let Some(t) = cur.filter(|t| t.finished_at.is_some() && t.files_changed > 0) {
                    children.push(self.render_changed_row(t, cx));
                }
                muted.resize(children.len(), cur.is_some_and(|t| t.reverted));
                cur = self.turns.get(user_n);
                user_n += 1;
            }
            children.push(match &items[ix] {
                Item::Msg {
                    role: Role::User,
                    text,
                    at,
                    ..
                } => self.render_user_msg(ix, (user_n - 1) as u32, text, *at, cur, cx),
                // A child thread's report: a heading line, then its reply.
                Item::Msg {
                    role: Role::System,
                    text,
                    prepared,
                    ..
                } if let Some((head, body)) = text.split_once("\n\n") => div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .px_3()
                    .py_2()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(pal.border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(crate::theme::text::SM))
                            .text_color(pal.muted_fg)
                            .child(icon("list-tree").with_size(px(13.)))
                            .child(head.to_owned()),
                    )
                    .child({
                        let message = prepared.prepare(body, image_workspace.as_ref(), false);
                        self.rich_text(format!("note{ix}"), message.markdown(body), &pal, cx)
                    })
                    .into_any_element(),
                Item::Msg {
                    role: Role::System,
                    text,
                    ..
                } => div()
                    .flex()
                    .justify_center()
                    .text_size(px(crate::theme::text::SM))
                    .text_color(pal.muted_fg)
                    .child(text.clone())
                    .into_any_element(),
                Item::Msg {
                    text, at, prepared, ..
                } => {
                    let group = SharedString::from(format!("amsg-{ix}"));
                    let message = prepared.prepare(text, image_workspace.as_ref(), true);
                    div()
                        .group(group.clone())
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(self.gallery_message(
                            format!("msg{ix}"),
                            text,
                            &message,
                            &visible_images,
                            &pal,
                            cx,
                        ))
                        .when(self.settings.show_timestamps, |d| {
                            d.child(hover_time(*at, group, &pal))
                        })
                        .into_any_element()
                }
                Item::Approval(a) => self.render_approval(a, cx),
                Item::Tool(_) => unreachable!(),
            });
            ix += 1;
        }
        for (i, t) in self.tl.thinking.iter().enumerate() {
            if t.at >= items.len() {
                children.push(self.render_thinking(i, t, cx));
            }
        }
        if let Some(live) = &self.tl.live {
            // Image markup is prepared after completion, once the full message is available.
            children.push(
                self.chat_markdown("live", &live.text, &pal, cx)
                    .stream_fade(!theme::reduce_motion())
                    .into_any_element(),
            );
        }
        if let Some(p) = plan
            && !plan_done
        {
            children.push(self.render_plan(p, working, cx));
        }
        if let Some(t) = cur.filter(|t| t.finished_at.is_some() && t.files_changed > 0) {
            children.push(self.render_changed_row(t, cx));
        }
        muted.resize(children.len(), cur.is_some_and(|t| t.reverted));
        if working {
            let secs = self
                .tl
                .working_since()
                .map_or(0, |t| (now_ms() - t).max(0) / 1000);
            children.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(crate::theme::text::MD))
                    .text_color(pal.muted_fg)
                    .child(crate::sidebar::spinner(&pal, 14.))
                    .child(format!("Working for {}", crate::cards::fmt_secs(secs)))
                    .into_any_element(),
            );
        }
        if let Some(err) = &self.tl.turn_error {
            let text = if err == "interrupted" {
                "Interrupted".to_owned()
            } else {
                format!("Turn failed: {err}")
            };
            // Resend the turn's prompt as it was, or put it in the composer to change first.
            let actions = self
                .tl
                .last_prompt()
                .filter(|_| self.idle() && self.connected())
                .map(|p| {
                    let (retry, edit) = (p.to_owned(), p.to_owned());
                    [
                        Button::new("turn-retry")
                            .ghost()
                            .xsmall()
                            .icon(icon("rotate-ccw"))
                            .label("Retry")
                            .on_click(cx.listener(move |app, _, window, cx| {
                                if let Some(id) = app.selected.clone() {
                                    app.send_prompt(id, retry.clone(), window, cx);
                                }
                            })),
                        Button::new("turn-edit")
                            .ghost()
                            .xsmall()
                            .icon(icon("pencil"))
                            .label("Edit and resend")
                            .on_click(cx.listener(move |app, _, window, cx| {
                                let id = app.selected.clone();
                                app.restore_prompt(id.as_ref(), &edit, window, cx);
                                app.input.update(cx, |i, cx| i.focus(window, cx));
                            })),
                    ]
                });
            children.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(crate::theme::text::MD))
                    .text_color(pal.error_fg)
                    .child(icon("circle-x").with_size(Size::Size(px(crate::theme::glyph::MD))))
                    .child(text)
                    .children(actions.into_iter().flatten())
                    .into_any_element(),
            );
        }
        if children.is_empty() && !self.loading {
            return self.render_empty(cx);
        }
        let children: Vec<AnyElement> = children
            .into_iter()
            .enumerate()
            // Items never shrink: in this fixed-height column, a card that clips its content
            // (the approval card) would otherwise collapse to nothing once history is long.
            .map(|(i, c)| {
                let item = div().flex_shrink_0().child(c);
                if muted.get(i).copied().unwrap_or(false) {
                    item.opacity(0.5).into_any_element()
                } else {
                    item.into_any_element()
                }
            })
            .collect();
        div()
            .id("timeline")
            .flex()
            .flex_col()
            .gap(px(14.))
            .flex_1()
            .min_h_0()
            .px_4()
            .pt_4()
            .pb_2()
            .font_family(if self.settings.chat_font.is_empty() {
                theme::sans()
            } else {
                self.settings.chat_font.clone().into()
            })
            .text_size(px(self.settings.chat_font_size))
            .line_height(relative(self.settings.chat_line_height.factor()))
            .overflow_y_scroll()
            .track_scroll(&self.timeline)
            .children(children)
            .child(visible_images.finish(self.linked_images.clone()))
            .into_any_element()
    }

    pub(crate) fn render_no_thread(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.projects.is_empty() {
            return self.render_onboarding(cx);
        }
        let pal = palette(cx);
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .text_color(pal.muted_fg)
            .child(icon("message-square").with_size(Size::Size(px(crate::theme::glyph::XL))))
            .child(
                div()
                    .mt(px(6.))
                    .text_size(px(crate::theme::text::XL))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.foreground)
                    .child("No thread selected"),
            )
            .child(
                div()
                    .text_size(px(crate::theme::text::MD))
                    .child("Pick one from the sidebar, or press Ctrl+N to start a new thread."),
            )
            .into_any_element()
    }

    /// An empty thread or draft: a hint and the keys that matter.
    pub(crate) fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.projects.is_empty() {
            return self.render_onboarding(cx);
        }
        let pal = palette(cx);
        let project = self
            .project_root()
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .to_owned();
        let key = |k: &'static str, what: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(5.))
                        .border_1()
                        .border_color(pal.border)
                        .bg(pal.card)
                        .font_family(theme::mono())
                        .text_size(px(crate::theme::text::XS))
                        .child(k),
                )
                .child(what)
        };
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .text_color(pal.muted_fg)
            .child(
                icon("sparkles")
                    .with_size(Size::Size(px(crate::theme::glyph::XL)))
                    .text_color(pal.primary),
            )
            .child(
                div()
                    .mt(px(6.))
                    .text_size(px(crate::theme::text::XL))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.foreground)
                    .child(if project.is_empty() {
                        "What should we work on?".to_owned()
                    } else {
                        format!("What should we work on in {project}?")
                    }),
            )
            .child(
                div()
                    .text_size(px(crate::theme::text::MD))
                    .child("Describe a task, or mention files with @."),
            )
            .child(
                div()
                    .mt(px(14.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .text_size(px(crate::theme::text::SM))
                    .child(key("Ctrl+N", "New thread"))
                    .child(key("Enter", "Send, Shift+Enter for a new line"))
                    .child(key("Ctrl+K", "Command palette")),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bunshn_protocol::{Approval, Message, ThreadId, ToolCall};

    #[core::prelude::v1::test]
    fn clock_times() {
        use chrono::TimeZone as _;
        let now = chrono::Local
            .with_ymd_and_hms(2026, 12, 3, 18, 0, 0)
            .unwrap();
        let ms = |y, mo, d, h, mi| {
            chrono::Local
                .with_ymd_and_hms(y, mo, d, h, mi, 0)
                .unwrap()
                .timestamp_millis()
        };
        assert_eq!(clock_time(ms(2026, 12, 3, 9, 5), now), "09:05");
        assert_eq!(clock_time(ms(2026, 11, 28, 14, 30), now), "28 Nov 14:30");
        assert_eq!(clock_time(ms(2025, 1, 2, 7, 0), now), "2 Jan 2025 07:00");
    }

    fn msg(id: i64) -> Message {
        Message {
            id,
            thread_id: ThreadId("t".into()),
            role: Role::Assistant,
            text: format!("m{id}"),
            created_at: 0,
            message_id: None,
        }
    }

    fn call(id: &str, after: i64) -> ToolCall {
        ToolCall {
            thread_id: ThreadId("t".into()),
            call_id: id.into(),
            name: "Bash".into(),
            input_summary: String::new(),
            input_json: String::new(),
            ok: None,
            output_excerpt: None,
            after_message_id: after,
            started_at: 0,
            finished_at: None,
        }
    }

    #[core::prelude::v1::test]
    fn tool_calls_follow_their_message_and_approvals_follow_calls() {
        let st = TimelineState::from_timeline(Timeline {
            messages: vec![msg(5), msg(9)],
            tool_calls: vec![call("a", 5), call("b", 5), call("c", 9), call("z", 0)],
            approvals: vec![Approval {
                approval_id: ApprovalId("ap".into()),
                thread_id: ThreadId("t".into()),
                call_id: Some("b".into()),
                tool_name: "Bash".into(),
                input_summary: String::new(),
                input_json: String::new(),
                questions: Vec::new(),
            }],
            plan: None,
            plan_after_message_id: None,
        });
        let seq: Vec<String> = st
            .items
            .iter()
            .map(|i| match i {
                Item::Msg { text, .. } => text.clone(),
                Item::Tool(t) => t.call_id.clone(),
                Item::Approval(a) => format!("ap:{}", a.id.0),
            })
            .collect();
        assert_eq!(seq, ["z", "m5", "a", "b", "ap:ap", "m9", "c"]);
        assert!(st.pending_approval().is_some());
    }

    #[core::prelude::v1::test]
    fn final_message_replaces_live_text() {
        let mut st = TimelineState::default();
        st.delta("m1", "he");
        st.delta("m1", "llo");
        assert_eq!(st.live.as_ref().unwrap().text, "hello");
        st.apply(Event::MessageAppended {
            thread_id: ThreadId("t".into()),
            role: Role::Assistant,
            text: "hello".into(),
            message_id: Some("m1".into()),
        });
        assert!(st.live.is_none());
        assert_eq!(st.items.len(), 1);
    }

    #[core::prelude::v1::test]
    fn reasoning_stretches_end_at_text_and_close_with_the_turn() {
        let mut st = TimelineState::default();
        st.reasoning("a");
        st.reasoning("b");
        st.thinking[0].open = true;
        st.delta("m1", "hi");
        st.apply(Event::MessageAppended {
            thread_id: ThreadId("t".into()),
            role: Role::Assistant,
            text: "hi".into(),
            message_id: Some("m1".into()),
        });
        st.reasoning("c");
        let rows: Vec<_> = st
            .thinking
            .iter()
            .map(|t| (t.at, t.text.as_str()))
            .collect();
        assert_eq!(rows, [(0, "ab"), (1, "c")]);
        assert!(st.thinking[0].ended.is_some() && st.thinking[1].ended.is_none());
        st.apply(Event::TurnCompleted {
            thread_id: ThreadId("t".into()),
            turn_id: bunshn_protocol::TurnId("u".into()),
            ok: true,
            error: None,
            usage: None,
        });
        assert!(st.thinking.iter().all(|t| t.ended.is_some() && !t.open));
    }

    #[core::prelude::v1::test]
    fn older_page_goes_on_top_and_places_the_plan() {
        let page = |messages, tool_calls| Timeline {
            messages,
            tool_calls,
            approvals: Vec::new(),
            plan: Some(Vec::new()),
            // The plan followed message 2, which only the older page holds.
            plan_after_message_id: Some(2),
        };
        let mut st =
            TimelineState::from_page(page(vec![msg(5), msg(9)], vec![call("c", 5)]), true, 3);
        assert_eq!(
            (st.plan_at, st.first_id, st.users_before),
            (Some(0), Some(5), 3)
        );
        st.prepend(page(vec![msg(1), msg(2)], vec![call("z", 0)]), false, 0);
        let seq: Vec<String> = st
            .items
            .iter()
            .map(|i| match i {
                Item::Msg { text, .. } => text.clone(),
                Item::Tool(t) => t.call_id.clone(),
                Item::Approval(a) => format!("ap:{}", a.id.0),
            })
            .collect();
        assert_eq!(seq, ["z", "m1", "m2", "m5", "c", "m9"]);
        // Right after m2.
        assert_eq!(st.plan_at, Some(3));
        assert_eq!((st.more, st.first_id, st.users_before), (false, Some(1), 0));
    }
}
