//! Timeline model (messages, tool calls, approvals, streaming text) and its rendering.

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    bubble::{Bubble, BubbleVariant},
    label::Label,
    message::MessageAlignment,
    spinner::Spinner,
    text::TextView,
};
use gpui_kit::*;
use tern_protocol::{ApprovalDecision, ApprovalId, Event, Role, Timeline};

use crate::TernApp;

pub struct ToolItem {
    pub call_id: String,
    pub name: String,
    pub summary: String,
    pub input_json: String,
    pub ok: Option<bool>,
    pub output: Option<String>,
    pub expanded: bool,
}

pub struct ApprovalItem {
    pub id: ApprovalId,
    pub call_id: Option<String>,
    pub tool_name: String,
    pub summary: String,
    pub resolved: Option<ApprovalDecision>,
}

pub enum Item {
    Msg { role: Role, text: String },
    Tool(ToolItem),
    Approval(ApprovalItem),
}

/// A streaming assistant message that its final `MessageAppended` will replace.
pub struct Live {
    pub message_id: String,
    pub text: String,
}

#[derive(Default)]
pub struct TimelineState {
    pub items: Vec<Item>,
    pub live: Option<Live>,
    /// Set when the last turn failed; cleared when the next one starts.
    pub turn_error: Option<String>,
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
        place(&mut st, &t, &mut placed, 0);
        for m in &t.messages {
            st.items.push(Item::Msg {
                role: m.role,
                text: m.text.clone(),
            });
            place(&mut st, &t, &mut placed, m.id);
        }
        // Calls placed after a message that no longer exists go last.
        for i in 0..placed.len() {
            if !placed[i] {
                place(&mut st, &t, &mut placed, t.tool_calls[i].after_message_id);
            }
        }
        for a in t.approvals {
            st.add_approval(ApprovalItem {
                id: a.approval_id,
                call_id: a.call_id,
                tool_name: a.tool_name,
                summary: a.input_summary,
                resolved: None,
            });
        }
        st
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

    pub fn pending_approval(&self) -> Option<&ApprovalItem> {
        self.items.iter().rev().find_map(|i| match i {
            Item::Approval(a) if a.resolved.is_none() => Some(a),
            _ => None,
        })
    }

    pub fn delta(&mut self, message_id: &str, text: &str) {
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
                self.items.push(Item::Msg { role, text });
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
                        t.output = Some(output_excerpt);
                        break;
                    }
                }
            }
            Event::ApprovalRequested {
                approval_id,
                tool_name,
                input_summary,
                call_id,
                ..
            } => self.add_approval(ApprovalItem {
                id: approval_id,
                call_id,
                tool_name,
                summary: input_summary,
                resolved: None,
            }),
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
                self.turn_error = (!ok).then(|| error.unwrap_or_else(|| "failed".into()));
            }
            _ => {}
        }
    }
}

impl TernApp {
    pub(crate) fn render_timeline(&self, working: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let mut children: Vec<AnyElement> = Vec::new();
        for (ix, item) in self.tl.items.iter().enumerate() {
            children.push(match item {
                Item::Msg {
                    role: Role::User,
                    text,
                } => Bubble::new()
                    .alignment(MessageAlignment::End)
                    .with_variant(BubbleVariant::Tinted)
                    .child(text.clone())
                    .into_any_element(),
                Item::Msg {
                    role: Role::System,
                    text,
                } => div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(text.clone())
                    .into_any_element(),
                Item::Msg { text, .. } => {
                    TextView::markdown(ElementId::Name(format!("msg{ix}").into()), text.clone())
                        .into_any_element()
                }
                Item::Tool(t) => self.render_tool(ix, t, cx),
                Item::Approval(a) => self.render_approval(a, cx),
            });
        }
        if let Some(live) = &self.tl.live {
            children.push(div().child(live.text.clone()).into_any_element());
        } else if working {
            children.push(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(Spinner::new().small())
                    .child(Label::new("Working…"))
                    .into_any_element(),
            );
        }
        if let Some(err) = &self.tl.turn_error {
            let (text, color) = if err == "interrupted" {
                ("Interrupted".to_owned(), theme.muted_foreground)
            } else {
                (format!("Turn failed: {err}"), theme.danger)
            };
            children.push(
                div()
                    .text_sm()
                    .text_color(color)
                    .child(text)
                    .into_any_element(),
            );
        }
        div()
            .id("timeline")
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            .min_h_0()
            .p_4()
            .overflow_y_scroll()
            .track_scroll(&self.timeline)
            .children(children)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::{Approval, Message, ThreadId, ToolCall};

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
            }],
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
}
