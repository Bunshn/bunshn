//! Tool-call rows and approval cards.

use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    label::Label,
    spinner::Spinner,
};
use gpui_kit::*;
use tern_protocol::{ApprovalDecision, ApprovalId, Request};

use crate::TernApp;
use crate::timeline::{ApprovalItem, Item, ToolItem};

fn tool_icon(name: &str) -> IconName {
    match name {
        "Bash" => IconName::SquareTerminal,
        "Read" | "Write" | "Edit" | "NotebookEdit" => IconName::FileText,
        "Grep" | "Glob" => IconName::Search,
        "WebFetch" | "WebSearch" => IconName::Globe,
        _ => IconName::Bot,
    }
}

fn mono_block(id: impl Into<ElementId>, text: String, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    div()
        .id(id)
        .px_3()
        .py_2()
        .max_h(px(240.))
        .overflow_y_scroll()
        .rounded_md()
        .bg(theme.muted)
        .font_family(theme.mono_font_family.clone())
        .text_sm()
        .child(text)
}

impl TernApp {
    pub(crate) fn render_tool(
        &self,
        ix: usize,
        t: &ToolItem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let state = match t.ok {
            None => Spinner::new().small().into_any_element(),
            Some(true) => Icon::new(IconName::CircleCheck)
                .small()
                .text_color(theme.success)
                .into_any_element(),
            Some(false) => Icon::new(IconName::CircleX)
                .small()
                .text_color(theme.danger)
                .into_any_element(),
        };
        let border = if t.ok == Some(false) {
            theme.danger
        } else {
            theme.border
        };
        let header = div()
            .id(("tool", ix))
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .cursor_pointer()
            .on_click(cx.listener(move |app, _, _, cx| {
                if let Some(Item::Tool(t)) = app.tl.items.get_mut(ix) {
                    t.expanded = !t.expanded;
                }
                cx.notify();
            }))
            .child(Icon::new(tool_icon(&t.name)).small())
            .child(Label::new(t.name.clone()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .font_family(theme.mono_font_family.clone())
                    .child(t.summary.clone()),
            )
            .child(state)
            .child(
                Icon::new(if t.expanded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .small(),
            );
        let mut card = div()
            .rounded_lg()
            .border_1()
            .border_color(border)
            .child(header);
        if t.expanded {
            let mut body = div().flex().flex_col().gap_2().px_3().pb_3();
            body = body.child(mono_block(("in", ix), t.input_json.clone(), cx));
            if let Some(out) = &t.output {
                body = body.child(mono_block(("out", ix), out.clone(), cx));
            }
            card = card.child(body);
        }
        card.into_any_element()
    }

    pub(crate) fn render_approval(&self, a: &ApprovalItem, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        if let Some(decision) = a.resolved {
            let (icon, color, label) = match decision {
                ApprovalDecision::AllowOnce => (IconName::CircleCheck, theme.success, "Allowed"),
                ApprovalDecision::AllowAlways => {
                    (IconName::CircleCheck, theme.success, "Always allowed")
                }
                ApprovalDecision::Deny => (IconName::CircleX, theme.danger, "Denied"),
            };
            return div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(Icon::new(icon).small().text_color(color))
                .child(label)
                .child(
                    div()
                        .font_family(theme.mono_font_family.clone())
                        .truncate()
                        .child(format!("{} {}", a.tool_name, a.summary)),
                )
                .into_any_element();
        }
        let button = |id: &'static str, label: &'static str, d: ApprovalDecision| {
            let approval = a.id.clone();
            Button::new(id)
                .label(label)
                .on_click(cx.listener(move |app, _, _, cx| app.answer(approval.clone(), d, cx)))
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(theme.warning)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(Icon::new(tool_icon(&a.tool_name)))
                    .child(Label::new(format!("Allow {}?", a.tool_name)))
                    .child(div().text_xs().text_color(theme.warning).child("Needs you")),
            )
            .child(mono_block(
                ElementId::Name(format!("ap-{}", a.id.0).into()),
                a.summary.clone(),
                cx,
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(button("once", "Allow once", ApprovalDecision::AllowOnce).primary())
                    .child(button(
                        "always",
                        "Always allow",
                        ApprovalDecision::AllowAlways,
                    ))
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Enter allows, Esc denies"),
                    )
                    .child(button("deny", "Deny", ApprovalDecision::Deny).ghost()),
            )
            .into_any_element()
    }

    pub(crate) fn answer(
        &mut self,
        approval_id: ApprovalId,
        decision: ApprovalDecision,
        cx: &mut Context<Self>,
    ) {
        self.request(
            Request::AnswerApproval {
                approval_id,
                decision,
                message: None,
            },
            cx,
            |app, reply, cx| {
                if let Some(Err(e)) = reply {
                    app.error = Some(e);
                    cx.notify();
                }
            },
        );
    }
}
