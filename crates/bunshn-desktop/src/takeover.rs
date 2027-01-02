//! An agent that gets the conversation from Bunshn (`bunshn_protocol::Handoff`): the strip over
//! the message box before it does, the line in the chat after, and the tab with the text.

use bunshn_protocol::{
    HandedOver, Handoff, HandoffReason, Provider, Request, Response, Thread, ThreadId, ThreadStatus,
};
use gpui_kit::component::{
    Disableable as _, Side, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenuItem},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::cards::glyph;
use crate::settings::PanelTab;
use crate::sidebar::icon;
use crate::theme::{self, Palette, palette, text};
use crate::{BunshnApp, tokens};

/// The clock that stands for a lost session.
const LOST: &str = "rotate-ccw-clock";

#[derive(Default)]
pub(crate) struct Takeover {
    /// What the open thread's agent gets with the next message.
    next: Option<Handoff>,
    open: Option<Open>,
}

/// What the Handoff tab shows.
struct Open {
    thread: ThreadId,
    /// `None`: what the agent is about to get.
    id: Option<i64>,
    got: Handoff,
    text: Entity<TextareaState>,
}

/// Who runs the harness's models. OpenCode's depend on the model.
fn company(p: Provider) -> &'static str {
    match p {
        Provider::ClaudeCode => "Anthropic",
        Provider::Codex => "OpenAI",
        Provider::Grok => "xAI",
        Provider::OpenCode => "OpenCode",
        Provider::Antigravity => "Google",
    }
}

fn count(n: u32, one: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{n} {one}{s}")
}

fn size(info: &HandedOver) -> String {
    format!("{} tokens", tokens(info.tokens.into()))
}

/// The strip's words: what happens, and what goes along.
fn strip_words(t: &Thread, reason: HandoffReason, next: Option<&Handoff>) -> (String, String) {
    let to = t.provider.agent();
    let what = match reason {
        HandoffReason::Harness => format!("{to} takes over with your next message"),
        HandoffReason::SessionLost => format!("{to} no longer has this session"),
        HandoffReason::Fork | HandoffReason::Folder => {
            format!("{to} gets the conversation with your next message")
        }
    };
    let along = match next.map(|n| &n.info) {
        None => String::new(),
        Some(i) if i.messages == 0 => "It starts empty".into(),
        Some(i) => format!(
            "{}, {}, go to {}",
            count(i.messages, "message"),
            size(i),
            company(t.provider)
        ),
    };
    (what, along)
}

/// The line in the chat: what happened, and what the agent got.
fn line_words(i: &HandedOver) -> (String, String) {
    let to = i.to.agent();
    let what = match i.reason {
        HandoffReason::Harness => String::new(),
        HandoffReason::SessionLost => format!("{to} no longer had this session"),
        HandoffReason::Fork => format!("{to} goes on from here"),
        HandoffReason::Folder => format!("{to} goes on in another folder"),
    };
    let got = match (i.reason, i.messages) {
        (HandoffReason::Harness, 0) => "Started empty".into(),
        (HandoffReason::Harness, _) => format!("Takes the conversation along · {}", size(i)),
        (_, 0) => "and started empty".into(),
        (HandoffReason::Fork, _) => format!("with the conversation, {}", size(i)),
        _ => format!("so it got the conversation, {}", size(i)),
    };
    (what, got)
}

/// The rows of the tab: icon, name, details, tokens.
fn rows(h: &Handoff) -> Vec<(&'static str, &'static str, String, Option<u32>)> {
    let mut out = Vec::new();
    let all = count(h.info.messages, "message");
    let said = match (h.left_out, h.shortened) {
        (0, 0) => format!("all {all}, word for word"),
        (0, cut) => format!("{all}, {cut} cut in the middle"),
        (out, 0) => format!("{all}, the oldest {out} left out"),
        (out, cut) => format!("{all}, the oldest {out} left out, {cut} cut in the middle"),
    };
    let size = Some(h.conversation_tokens);
    out.push(("message-square", "Conversation", said, size));
    if h.files > 0 {
        let mut files = count(h.files, "file");
        if looks_up(h) {
            files += ", with the diff to read on demand";
        }
        out.push(("file-diff", "Changed files", files, Some(h.files_tokens)));
    }
    if h.tasks_done + h.tasks_open > 0 {
        let tasks = [(h.tasks_done, "done"), (h.tasks_open, "open")];
        let tasks = tasks.iter().filter(|(n, _)| *n > 0);
        let tasks: Vec<String> = tasks.map(|(n, what)| format!("{n} {what}")).collect();
        let size = Some(h.tasks_tokens);
        out.push(("list-checks", "Tasks", tasks.join(", "), size));
    }
    if !h.attachments.is_empty() {
        let files = count(h.attachments.len() as u32, "file");
        let names = h.attachments.join(", ");
        let files = format!("{files}: {names}");
        out.push(("paperclip", "Attachments", files, None));
    }
    out
}

/// Whether the text told the agent that it can look up the rest. It does that at its end.
fn looks_up(h: &Handoff) -> bool {
    let end = h.text.rsplit_once("\n\nNot included: ");
    end.is_some_and(|(_, end)| end.contains("read_changes"))
}

fn left_behind(h: &Handoff) -> String {
    let from = h.info.from;
    let mut what = vec![format!("{}\u{2019}s reasoning", from.agent())];
    if h.own_memory {
        what.push("its own memory".into());
    }
    if h.tool_calls > 0 {
        what.push(format!(
            "the output of {}",
            count(h.tool_calls, "tool call")
        ));
    }
    let what = match what.pop() {
        Some(last) if what.len() == 1 => format!("{} and {last}.", what[0]),
        Some(last) if !what.is_empty() => format!("{}, and {last}.", what.join(", ")),
        last => last.unwrap_or_default() + ".",
    };
    if h.tool_calls > 0 && looks_up(h) {
        let to = h.info.to.agent();
        return format!("{what} {to} can look those outputs up in this thread when it needs them.");
    }
    what
}

fn harness(p: Provider, color: Hsla) -> impl IntoElement {
    glyph(crate::providers::glyph(p), theme::glyph::MD, color)
}

impl BunshnApp {
    /// Bring the strip and the tab in line with the open thread.
    pub(crate) fn takeover_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.selected_thread();
        let waits = t.filter(|t| t.handoff.is_some());
        let Some(id) = waits.map(|t| t.id.clone()) else {
            self.takeover.next = None;
            if self.takeover.open.as_ref().is_some_and(|o| o.id.is_none()) {
                self.takeover.open = None;
            }
            return;
        };
        if waits.is_none_or(|t| t.status != ThreadStatus::Idle) {
            return;
        }
        let req = Request::PreviewHandoff {
            thread_id: id.clone(),
        };
        self.request_in(req, window, cx, move |app, reply, window, cx| {
            let still = app
                .selected_thread()
                .is_some_and(|t| t.id == id && t.handoff.is_some());
            if let Some(Ok(Response::Handoff(h))) = reply
                && still
            {
                if app.takeover.open.as_ref().is_some_and(|o| o.id.is_none()) {
                    app.put_handoff(id, None, h.clone(), window, cx);
                }
                app.takeover.next = Some(h);
                cx.notify();
            }
        });
    }

    /// The open thread's agent got what the tab said it would.
    pub(crate) fn handed_over(
        &mut self,
        thread: &ThreadId,
        id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let waits = |o: &Open| o.id.is_none() && o.thread == *thread;
        if self.takeover.open.as_ref().is_some_and(waits) {
            self.fetch_handoff(thread.clone(), id, false, window, cx);
        }
    }

    /// Another thread comes on screen.
    pub(crate) fn takeover_leave(&mut self) {
        self.takeover = Takeover::default();
    }

    pub(crate) fn takeover_shown(&self) -> bool {
        self.takeover.open.is_some()
    }

    pub(crate) fn takeover_close(&mut self) {
        self.takeover.open = None;
    }

    fn put_handoff(
        &mut self,
        thread: ThreadId,
        id: Option<i64>,
        got: Handoff,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same = |o: &&Open| o.thread == thread && o.id == id && o.got.text == got.text;
        let text = match self.takeover.open.as_ref().filter(same) {
            Some(o) => o.text.clone(),
            None => cx.new(|cx| TextareaState::new(window, cx).default_value(got.text.clone())),
        };
        self.takeover.open = Some(Open {
            thread,
            id,
            got,
            text,
        });
    }

    fn fetch_handoff(
        &mut self,
        thread_id: ThreadId,
        id: i64,
        front: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if front && !self.in_main_window(window) {
            return self.show_in_main(window, cx, move |app, window, cx| {
                app.fetch_handoff(thread_id, id, front, window, cx)
            });
        }
        let req = Request::GetHandoff {
            thread_id: thread_id.clone(),
            id,
        };
        let from = self.selected.clone();
        self.request_in(req, window, cx, move |app, reply, window, cx| {
            if app.selected != from {
                return;
            }
            match reply {
                Some(Ok(Response::Handoff(h))) => {
                    app.put_handoff(thread_id, Some(id), h, window, cx);
                    if front {
                        app.show_tab(PanelTab::Handoff, window, cx);
                    }
                    cx.notify();
                }
                other => app.on_reply(other, cx),
            }
        });
    }

    fn view_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(id), Some(h)) = (self.selected.clone(), self.takeover.next.clone()) else {
            return;
        };
        self.put_handoff(id, None, h, window, cx);
        self.set_panel_tab(PanelTab::Handoff, window, cx);
    }

    /// Over the message box: what the thread's agent gets with the next message.
    pub(crate) fn render_takeover(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = self.selected_thread()?;
        let reason = t.handoff.filter(|_| t.status == ThreadStatus::Idle)?;
        let pal = palette(cx);
        let next = self.takeover.next.as_ref();
        let (what, along) = strip_words(t, reason, next);
        let empty = next.is_some_and(|n| n.info.messages == 0);
        let from = next.map_or(t.provider, |n| n.info.from);
        let marks = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .map(|d| match reason {
                HandoffReason::SessionLost => {
                    d.child(glyph(LOST, theme::glyph::MD, pal.warning_fg))
                }
                _ if from != t.provider => d
                    .child(harness(from, pal.foreground))
                    .child(glyph("arrow-right", theme::glyph::SM, pal.muted_fg))
                    .child(harness(t.provider, pal.foreground)),
                _ => d.child(harness(t.provider, pal.foreground)),
            });
        let app = cx.entity();
        let id = t.id.clone();
        let menu = Button::new("takeover-menu")
            .icon(icon("ellipsis"))
            .ghost()
            .xsmall()
            .disabled(next.is_none())
            .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, _| {
                let item = |label: &'static str, mark: &str, to_empty: bool| {
                    let (app, thread_id) = (app.clone(), id.clone());
                    PopupMenuItem::new(label)
                        .icon(icon(mark))
                        .checked(empty == to_empty)
                        .on_click(move |_, _, cx| {
                            let thread_id = thread_id.clone();
                            let req = Request::SetHandoff {
                                thread_id,
                                empty: to_empty,
                            };
                            app.update(cx, |app, cx| app.fire(req, cx));
                        })
                };
                menu.check_side(Side::Right)
                    .item(item("Take it along", "message-square", false))
                    .item(item("Start empty", "eraser", true))
            });
        let strip = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(14.))
            .py(px(6.))
            .rounded(px(12.))
            .bg(pal.card)
            .border_1()
            .border_color(pal.border)
            .text_size(px(text::MD))
            .child(marks)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .flex_wrap()
                    .min_w_0()
                    .gap_x(px(10.))
                    .child(div().font_weight(FontWeight::MEDIUM).child(what))
                    .child(div().text_color(pal.muted_fg).child(along)),
            )
            .when(next.is_some() && !empty, |d| {
                d.child(
                    Button::new("takeover-view")
                        .link()
                        .small()
                        .label("View")
                        .on_click(cx.listener(|app, _, window, cx| app.view_next(window, cx))),
                )
            })
            .child(menu);
        Some(strip.into_any_element())
    }

    /// The line in the chat of `thread` that says what its agent got.
    pub(crate) fn render_handed_over(
        &self,
        thread: &ThreadId,
        info: &HandedOver,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let line = || div().flex_1().min_w(px(12.)).h(px(1.)).bg(pal.border);
        let (what, got) = line_words(info);
        let view = (info.messages > 0).then(|| {
            let (thread, id) = (thread.clone(), info.id);
            div().flex().items_center().gap(px(6.)).child("·").child(
                div()
                    .id(SharedString::from(format!("handoff-{id}")))
                    .text_color(pal.primary)
                    .cursor_pointer()
                    .hover(|s| s.underline())
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.fetch_handoff(thread.clone(), id, true, window, cx)
                    }))
                    .child("View"),
            )
        });
        let row = || {
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .text_size(px(text::MD))
                .text_color(pal.muted_fg)
        };
        let bold = |s: &str| {
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.foreground)
                .child(s.to_owned())
        };
        if info.reason == HandoffReason::Harness {
            let names = row()
                .gap(px(6.))
                .child(harness(info.from, pal.muted_fg))
                .child(info.from.agent())
                .child(glyph("arrow-right", theme::glyph::SM, pal.muted_fg))
                .child(harness(info.to, pal.foreground))
                .child(bold(info.to.agent()));
            return div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(row().child(line()).child(names).child(line()))
                .child(row().gap(px(6.)).justify_center().child(got).children(view))
                .into_any_element();
        }
        let mark = match info.reason {
            HandoffReason::SessionLost => glyph(LOST, theme::glyph::MD, pal.warning_fg),
            _ => glyph(
                crate::providers::glyph(info.to),
                theme::glyph::MD,
                pal.foreground,
            ),
        };
        let said = row()
            .gap(px(6.))
            .min_w_0()
            .flex_wrap()
            .justify_center()
            .child(mark)
            .child(bold(&what))
            .child(got)
            .children(view);
        row()
            .child(line())
            .child(said)
            .child(line())
            .into_any_element()
    }

    /// The Handoff tab: what an agent got, or is about to get.
    pub(crate) fn render_takeover_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(open) = &self.takeover.open else {
            return div().into_any_element();
        };
        let pal = palette(cx);
        let h = &open.got;
        let to = h.info.to.agent();
        let title = match open.id {
            Some(_) => format!("What {to} got"),
            None => format!("What {to} gets with your next message"),
        };
        let muted = |s: String| {
            div()
                .text_size(px(text::MD))
                .text_color(pal.muted_fg)
                .child(s)
        };
        let head = |s: &'static str| {
            div()
                .text_size(px(text::MD))
                .font_weight(FontWeight::SEMIBOLD)
                .child(s)
        };
        let table = rows(h)
            .into_iter()
            .enumerate()
            .map(|(n, r)| table_row(n, r, &pal));
        let copy = h.text.clone();
        let again = self.again_without(open);
        let buttons = div()
            .flex()
            .flex_none()
            .flex_wrap()
            .gap(px(8.))
            .child(
                Button::new("handoff-copy")
                    .icon(icon("copy"))
                    .label("Copy")
                    .outline()
                    .small()
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))
                    }),
            )
            .children(again.map(|id| {
                Button::new("handoff-again")
                    .icon(icon("eraser"))
                    .label(format!("Start {to} again without it"))
                    .outline()
                    .small()
                    .tooltip("The agent forgets the conversation. The messages stay here.")
                    .on_click(cx.listener(move |app, _, _, cx| app.clear_context(id.clone(), cx)))
            }));
        div()
            .id("handoff-tab")
            .size_full()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .min_h_full()
                    .p_4()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(text::XL))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .child(muted(
                                "Put together by Bunshn from this thread. No model wrote it."
                                    .into(),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .rounded(px(10.))
                            .border_1()
                            .border_color(pal.border)
                            .bg(pal.card)
                            .children(table),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(head("Left behind"))
                            .child(muted(left_behind(h))),
                    )
                    .child(head("As text"))
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h(px(240.))
                            // The field fills only a height that is known.
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .font_family(theme::mono())
                                    .child(Textarea::new(&open.text).readonly(true).h_full()),
                            ),
                    )
                    .child(buttons),
            )
            .into_any_element()
    }

    /// The thread to start again without the handoff on show, if its agent still goes by it.
    fn again_without(&self, open: &Open) -> Option<ThreadId> {
        let t = self.selected_thread().filter(|t| t.id == open.thread)?;
        let last = self.tl.items.iter().rev().find_map(|i| match i {
            crate::timeline::Item::HandedOver { info, .. } => Some(info.id),
            _ => None,
        });
        let holds = open.id.is_some() && open.id == last && t.provider == open.got.info.to;
        let free = t.status == ThreadStatus::Idle && !self.tl.cleared();
        (holds && free && t.handoff.is_none()).then(|| t.id.clone())
    }
}

fn table_row(
    n: usize,
    (mark, name, says, size): (&'static str, &'static str, String, Option<u32>),
    pal: &Palette,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .px(px(12.))
        .py(px(10.))
        .text_size(px(text::MD))
        .when(n > 0, |d| d.border_t_1().border_color(pal.border))
        .child(glyph(mark, theme::glyph::MD, pal.muted_fg))
        .child(
            div()
                .flex_none()
                .w(px(100.))
                .font_weight(FontWeight::MEDIUM)
                .child(name),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(pal.muted_fg)
                .child(says),
        )
        .children(size.map(|n| {
            div()
                .flex_none()
                .text_color(pal.muted_fg)
                .child(tokens(n.into()))
        }))
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{
        HandedOver, Handoff, HandoffReason, Provider, Request, Response, Thread, ThreadId,
        ThreadStatus,
    };
    use gpui_kit::{TestAppContext, VisualTestContext};

    use super::{left_behind, line_words, rows, strip_words};
    use crate::settings::PanelTab;

    fn handoff() -> Handoff {
        Handoff {
            info: HandedOver {
                id: 3,
                from: Provider::ClaudeCode,
                to: Provider::Codex,
                reason: HandoffReason::Harness,
                messages: 14,
                tokens: 3_100,
            },
            text: "Context".into(),
            shortened: 0,
            left_out: 0,
            conversation_tokens: 2_400,
            files: 4,
            files_tokens: 100,
            tasks_done: 3,
            tasks_open: 0,
            tasks_tokens: 100,
            attachments: vec!["retry-spec.pdf".into()],
            tool_calls: 31,
            own_memory: true,
        }
    }

    #[gpui_kit::test]
    fn the_tab_follows_what_the_agent_gets(cx: &mut TestAppContext) {
        let (app, cx) = crate::drawn::app(cx);
        let (cmds, asked) = async_channel::unbounded::<crate::net::Cmd>();
        let answer = move |cx: &mut VisualTestContext| {
            while let Ok(cmd) = asked.try_recv() {
                let got = match cmd.req {
                    Request::PreviewHandoff { .. } | Request::GetHandoff { .. } => handoff(),
                    _ => continue,
                };
                let _ = cmd.reply.try_send(Ok(Response::Handoff(got)));
                cx.run_until_parked();
            }
        };
        let id = ThreadId("t1".into());
        app.update_in(cx, |app, window, cx| {
            app.envs[0].cmds = cmds;
            app.threads = vec![Thread {
                status: ThreadStatus::Idle,
                provider: Provider::Codex,
                handoff: Some(HandoffReason::Harness),
                ..crate::drawn::working(1)
            }]
            .into();
            app.select(id.clone(), window, cx);
        });
        cx.run_until_parked();
        answer(cx);
        app.update_in(cx, |app, window, cx| {
            assert!(app.render_takeover(cx).is_some());
            app.view_next(window, cx);
            assert!(app.settings.places.on_show(PanelTab::Handoff));
            assert_eq!(app.takeover.open.as_ref().unwrap().id, None);
            // The message went out: the tab goes on with what the agent got.
            app.handed_over(&id, 3, window, cx);
        });
        cx.run_until_parked();
        answer(cx);
        app.update_in(cx, |app, window, cx| {
            app.threads[0].handoff = None;
            app.takeover_sync(window, cx);
            assert!(app.render_takeover(cx).is_none());
            assert_eq!(app.takeover.open.as_ref().unwrap().id, Some(3));
            app.select(ThreadId("t2".into()), window, cx);
            assert!(!app.takeover_shown());
        });
    }

    #[core::prelude::v1::test]
    fn the_words_say_who_gets_how_much() {
        let mut h = handoff();
        let mut t = crate::drawn::working(1);
        t.provider = Provider::Codex;
        let (what, along) = strip_words(&t, HandoffReason::Harness, Some(&h));
        assert_eq!(what, "Codex takes over with your next message");
        assert_eq!(along, "14 messages, 3.1k tokens, go to OpenAI");
        let said: Vec<String> = rows(&h).into_iter().map(|r| r.2).collect();
        assert_eq!(
            said,
            [
                "all 14 messages, word for word",
                "4 files",
                "3 done",
                "1 file: retry-spec.pdf"
            ]
        );
        assert_eq!(
            left_behind(&h),
            "Claude\u{2019}s reasoning, its own memory, and the output of 31 tool calls."
        );
        h.own_memory = false;
        assert_eq!(
            left_behind(&h),
            "Claude\u{2019}s reasoning and the output of 31 tool calls."
        );
        let text = std::mem::replace(
            &mut h.text,
            "Context\n\nNot included: x.\n\nread_changes the diffs".into(),
        );
        assert_eq!(rows(&h)[1].2, "4 files, with the diff to read on demand");
        assert!(left_behind(&h).ends_with(
            "tool calls. Codex can look those outputs up in this thread when it needs them."
        ));
        h.text = text;
        h.info.to = Provider::ClaudeCode;
        h.info.reason = HandoffReason::SessionLost;
        assert_eq!(
            left_behind(&h),
            "Claude\u{2019}s reasoning and the output of 31 tool calls."
        );
        assert_eq!(
            line_words(&h.info).1,
            "so it got the conversation, 3.1k tokens"
        );
        h.info.messages = 0;
        assert_eq!(line_words(&h.info).1, "and started empty");
    }

    #[gpui_kit::test]
    fn a_late_answer_takes_no_keyboard(cx: &mut TestAppContext) {
        let mut b = crate::toolwin::tests::Bunshn::new(cx);
        let front = b.late(
            |app, window, cx| app.fetch_handoff(ThreadId("t1".into()), 3, true, window, cx),
            |req| matches!(req, Request::GetHandoff { .. }).then(|| Response::Handoff(handoff())),
        );
        assert_eq!(front, Some(b.main), "its tab is always docked");
        b.act(|app, _, _| assert!(app.takeover_shown()));
    }
}
