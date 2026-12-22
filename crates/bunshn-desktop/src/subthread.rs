//! Sub-threads in their parent's chat: one card per child, where it was started. The card says
//! what the child is doing or asks its question; a click opens the child's chat in the side panel.

use std::collections::HashMap;

use bunshn_protocol::{Request, Response, Role, Thread, ThreadId, ThreadStatus};
use gpui_kit::component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{InputEvent, Textarea, TextareaState},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::cards::{describe, glyph, mono, shorten};
use crate::composer::To;
use crate::settings::PanelTab;
use crate::sidebar::{icon, spinner};
use crate::theme::palette;
use crate::timeline::{Item, Kid, TimelineState, ToolItem, UNFINISHED, error_text, hash};
use crate::{BunshnApp, TIMELINE_PAGE};

/// The selected thread's sub-threads as the chat shows them.
pub(crate) struct Kids {
    /// Each child's loaded chat, kept current by its events.
    pub tl: HashMap<ThreadId, TimelineState>,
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
            panel: None,
            inputs: HashMap::new(),
            list: ListState::new(0, ListAlignment::Top, px(600.)),
        }
    }
}

/// A message in one line: its closing question if it ends on one, else its first line of prose.
fn one_line(text: &str) -> String {
    let mut lines = text
        .lines()
        .map(|l| l.trim_start_matches(['#', '>', '-', '*', ' ']).trim())
        .filter(|l| !l.is_empty() && !l.starts_with(['|', '`']));
    let first = lines.next().unwrap_or_default();
    let last = lines.next_back().filter(|l| l.ends_with('?'));
    last.unwrap_or(first).replace("**", "").replace('`', "")
}

/// Where a sub-thread stands, in one line. While it works: the step it is on, else the latest
/// step or message of its turn. Otherwise why its turn failed, else its last reply.
fn state_line(tl: &TimelineState, working: bool, step: impl Fn(&ToolItem) -> String) -> String {
    if !working {
        if let Some(e) = &tl.turn_error {
            return one_line(&error_text(e));
        }
        let reply = tl.items.iter().rev().find_map(|i| match i {
            Item::Msg {
                role: Role::Assistant,
                text,
                ..
            } => Some(one_line(text)),
            _ => None,
        });
        return reply.unwrap_or_default();
    }
    // This turn only: a call that an earlier, stopped turn left open is not running.
    let turn = tl.items[tl.turn_start(tl.items.len())..].iter().rev();
    let running = turn.clone().find_map(|i| match i {
        Item::Tool(t) if t.ok.is_none() => Some(step(t)),
        _ => None,
    });
    let latest = || {
        turn.clone().find_map(|i| match i {
            Item::Tool(t) => Some(step(t)),
            Item::Msg {
                role: Role::User | Role::Assistant,
                text,
                ..
            } => Some(one_line(text)),
            _ => None,
        })
    };
    running.or_else(latest).unwrap_or_default()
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

    /// The same, as the chat places their cards.
    pub(crate) fn kid_cards(&self) -> Vec<Kid<'_>> {
        self.kid_threads()
            .into_iter()
            .map(|t| Kid {
                id: &t.id.0,
                created_at: t.created_at,
                title: &t.title,
            })
            .collect()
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
                move |app, reply, cx| {
                    if let Some(Ok(Response::TimelinePage {
                        timeline,
                        more,
                        users_before,
                    })) = reply
                        && app.kids.tl.contains_key(&id)
                    {
                        let tl = TimelineState::from_page(timeline, more, users_before);
                        app.kids.tl.insert(id.clone(), tl);
                        app.sync_kid_list();
                        app.load_kid_result(id, cx);
                        cx.notify();
                    }
                },
            );
        }
        self.sync_kid_list();
    }

    /// Whether a sub-thread's last turn went wrong before its events reached this app: a page
    /// holds the messages, not how the turn ended.
    fn load_kid_result(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let req = Request::GetTurns {
            thread_id: id.clone(),
        };
        self.request(req, cx, move |app, reply, cx| {
            if let Some(Ok(Response::Turns(turns))) = reply
                && turns.last().is_some_and(|t| t.ok == Some(false))
                && let Some(tl) = app.kids.tl.get_mut(&id)
                && tl.turn_error.is_none()
            {
                tl.turn_error = Some(UNFINISHED.into());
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
            let typed = self.unsent.texts.remove(&To::Thread(id.clone()));
            let input = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(1, 6)
                    .placeholder("Message this sub-thread")
                    .submit_on_enter(true)
                    .default_value(typed.unwrap_or_default())
            });
            let to = id.clone();
            cx.subscribe_in(
                &input,
                window,
                move |app, input, ev: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { shift: false, .. } = ev {
                        let text = input.read(cx).value().trim().to_owned();
                        if text.is_empty() || !app.connected() {
                            return;
                        }
                        input.update(cx, |i, cx| i.set_value("", window, cx));
                        app.send_prompt(to.clone(), text, window, cx);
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
            .when_some(self.kids.inputs.get(&t.id), |d, input| {
                d.child(div().flex_none().p_3().child(Textarea::new(input)))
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
        let ask = tl.and_then(|tl| tl.pending_approval()).filter(|_| needs);
        // Asked here, unless its chat beside this one asks it already.
        let (ask, beside) = match ask {
            Some(a) if self.kid_beside(&t.id) => (None, Some(a)),
            a => (a, None),
        };
        let state = match (t.status, tl) {
            (ThreadStatus::NeedsYou, _) => {
                beside.map_or_else(String::new, |a| match a.questions.first() {
                    Some(q) => one_line(&q.question),
                    None => one_line(&shorten(&a.summary, &root)),
                })
            }
            (status, Some(tl)) => state_line(tl, status == ThreadStatus::Working, |tool| {
                let d = describe(tool, &root, &|id| self.thread_label(id));
                let verb = if tool.ok.is_none() {
                    d.verb_run
                } else {
                    d.verb
                };
                format!("{verb} {}", d.target)
            }),
            (_, None) => String::new(),
        };
        let lead = match t.status {
            ThreadStatus::Working => spinner(&pal, 13.),
            ThreadStatus::NeedsYou => div()
                .flex_none()
                .size(px(8.))
                .rounded_full()
                .bg(pal.warning)
                .into_any_element(),
            ThreadStatus::Idle => {
                let (name, color) = if tl.is_some_and(|tl| tl.turn_error.is_some()) {
                    ("circle-x", pal.error_fg)
                } else if state.is_empty() {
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
            .child(
                Button::new(("kid-open", key as usize))
                    .icon(icon("maximize-2"))
                    .ghost()
                    .xsmall()
                    .tooltip("Open sub-thread")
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
            .when(!state.is_empty(), |d| {
                d.child(
                    div()
                        .px_3()
                        .pb(px(10.))
                        .truncate()
                        .text_size(px(crate::theme::text::SM))
                        .text_color(pal.muted_fg)
                        .child(state),
                )
            })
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
            }) => text.starts_with("Started from \u{201c}"),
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
            (Some(Item::Msg { role, text, .. }), _) if *role == Role::User => div()
                .flex()
                .justify_end()
                .child(
                    div()
                        .max_w(relative(0.85))
                        .px_3()
                        .py(px(6.))
                        .rounded(px(12.))
                        .bg(pal.message_surface)
                        .child(text.clone()),
                )
                .into_any_element(),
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
            (Some(Item::Tool(tool)), _) => {
                let d = describe(tool, &self.thread_dir(t), &|id| self.thread_label(id));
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
                    .child(div().flex_none().child(if tool.ok.is_none() {
                        d.verb_run
                    } else {
                        d.verb
                    }))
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

    use super::{TimelineState, one_line, state_line};

    #[core::prelude::v1::test]
    fn a_reply_becomes_one_line() {
        let table = "| Case | Before |\n|---|---|\n| a | b |\n\nThe **gain** is from `streaming`.";
        assert_eq!(one_line(table), "The gain is from streaming.");
        assert_eq!(
            one_line("## Done\n\nAll pass.\n\nShall I push?"),
            "Shall I push?"
        );
        assert_eq!(one_line(""), "");
    }

    #[core::prelude::v1::test]
    fn the_state_line_follows_the_turn() {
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
            state_line(&tl, working, |t| {
                let verb = if t.ok.is_none() { "Running" } else { "Ran" };
                format!("{verb} {}", t.summary)
            })
        };
        // The card always has a line while it works, so it does not change height.
        assert_eq!(after(vec![say(Role::User, "Do it")], true), "Do it");
        // Two calls at once: the one still running counts, not the latest.
        let two = vec![start("a"), start("b"), finish("b")];
        assert_eq!(after(two, true), "Running a");
        assert_eq!(after(vec![finish("a")], true), "Ran b");
        assert_eq!(after(vec![say(Role::Assistant, "Done.")], true), "Done.");
        assert_eq!(after(vec![end(true)], false), "Done.");
        // A turn that broke off mid-call says so, and its open call does not count later.
        let broken = vec![say(Role::User, "More"), start("c"), end(false)];
        assert_eq!(after(broken, false), "Turn failed: no credit");
        assert_eq!(after(vec![say(Role::User, "Again")], true), "Again");
    }
}
