//! Activity tab: what the agent did, built from the timeline's tool calls: totals, calls by
//! tool, a waterfall per turn and the slowest calls.

use bunshn_protocol::Role;
use gpui_kit::*;

use crate::BunshnApp;
use crate::panel::{section, tip};
use crate::theme::{Palette, palette};
use crate::timeline::Item;

/// One tool call, as the Activity tab sees it.
#[derive(Clone)]
struct Call {
    name: String,
    summary: String,
    start: i64,
    /// Finish, or now while running.
    end: i64,
    ok: Option<bool>,
}

/// The calls of one turn (everything after a user message, up to the next).
struct TurnCalls {
    /// 1-based, counting user messages.
    n: usize,
    start: i64,
    end: i64,
    calls: Vec<Call>,
}

use crate::timeline::now_ms;

/// `users_before`: user messages before the loaded page, so numbers match the whole thread.
fn turns_of(items: &[Item], users_before: usize) -> Vec<TurnCalls> {
    let now = now_ms();
    let mut out: Vec<TurnCalls> = Vec::new();
    let mut users = users_before;
    for it in items {
        match it {
            Item::Msg {
                role: Role::User,
                at,
                ..
            } => out.push(TurnCalls {
                n: if users_before == 0 {
                    out.len() + 1
                } else {
                    users += 1;
                    users
                },
                start: *at,
                end: *at,
                calls: Vec::new(),
            }),
            Item::Msg { at, .. } => {
                if let Some(t) = out.last_mut() {
                    t.end = t.end.max(*at);
                }
            }
            Item::Tool(c) if c.started_at > 0 => {
                if out.is_empty() {
                    // A page that starts mid-turn: these calls belong to the last unloaded turn.
                    out.push(TurnCalls {
                        n: users_before.max(1),
                        start: c.started_at,
                        end: c.started_at,
                        calls: Vec::new(),
                    });
                }
                let t = out.last_mut().expect("a turn");
                let end = c.finished_at.unwrap_or(now).max(c.started_at);
                t.start = t.start.min(c.started_at);
                t.end = t.end.max(end);
                t.calls.push(Call {
                    name: c.name.clone(),
                    summary: c.summary.clone(),
                    start: c.started_at,
                    end,
                    ok: c.ok,
                });
            }
            _ => {}
        }
    }
    out
}

/// "850ms", "4.2s", "1m 12s".
pub(crate) fn dur(ms: i64) -> String {
    let ms = ms.max(0);
    match ms {
        0..=999 => format!("{ms}ms"),
        1000..=59_999 => format!("{:.1}s", ms as f64 / 1000.),
        _ => format!("{}m {}s", ms / 60_000, (ms % 60_000) / 1000),
    }
}

/// Colour of a tool by what it does: shell, edit, read, or anything else.
fn tool_tone(pal: &Palette, name: &str) -> Hsla {
    let n = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| n.contains(w));
    if has(&["bash", "shell", "command", "exec", "terminal"]) {
        pal.warning_fg
    } else if has(&["edit", "write", "patch", "create", "delete"]) {
        pal.success
    } else if has(&[
        "read", "grep", "glob", "search", "list", "view", "fetch", "ls",
    ]) {
        pal.info
    } else {
        pal.primary
    }
}

pub(crate) fn tile(pal: &Palette, label: &str, value: String, tone: Option<Hsla>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .p(px(10.))
        .rounded(px(8.))
        .bg(pal.card)
        .border_1()
        .border_color(pal.border)
        .child(
            div()
                .text_size(px(crate::theme::text::XL))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tone.unwrap_or(pal.foreground))
                .child(value),
        )
        .child(
            div()
                .text_size(px(crate::theme::text::XS))
                .text_color(pal.muted_fg)
                .truncate()
                .child(label.to_owned()),
        )
}

impl BunshnApp {
    /// What the agent did: totals, calls by tool, a waterfall per turn and the slowest calls.
    pub(crate) fn render_activity(&self, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let root = self.project_root();
        let turns = turns_of(&self.tl.items, self.tl.users_before);
        let calls: Vec<&Call> = turns.iter().flat_map(|t| &t.calls).collect();
        if calls.is_empty() {
            return div()
                .p_4()
                .text_size(px(crate::theme::text::MD))
                .text_color(pal.muted_fg)
                .child("No tool calls yet. Each call the agent makes shows up here.")
                .into_any_element();
        }
        let failed = calls.iter().filter(|c| c.ok == Some(false)).count();
        let tool_ms: i64 = calls.iter().map(|c| c.end - c.start).sum();
        let tiles = div()
            .flex()
            .gap(px(8.))
            .child(tile(&pal, "Tool calls", calls.len().to_string(), None))
            .child(tile(
                &pal,
                "Failed",
                failed.to_string(),
                (failed > 0).then_some(pal.error_fg),
            ))
            .child(tile(&pal, "Tool time", dur(tool_ms), None));

        // By tool: count and time, the busiest first.
        let mut by: Vec<(String, usize, i64)> = Vec::new();
        for c in &calls {
            match by.iter_mut().find(|(n, ..)| *n == c.name) {
                Some(e) => {
                    e.1 += 1;
                    e.2 += c.end - c.start;
                }
                None => by.push((c.name.clone(), 1, c.end - c.start)),
            }
        }
        by.sort_by_key(|(_, n, ms)| std::cmp::Reverse((*n, *ms)));
        let top = by.first().map_or(1, |(_, n, _)| *n).max(1);
        let by_tool = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(by.iter().take(8).map(|(name, n, ms)| {
                let tone = tool_tone(&pal, name);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .text_size(px(crate::theme::text::SM))
                            .child(div().truncate().child(name.clone()))
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(pal.muted_fg)
                                    .child(format!("{n} · {}", dur(*ms))),
                            ),
                    )
                    .child(
                        div()
                            .h(px(4.))
                            .w_full()
                            .rounded_full()
                            .bg(pal.border)
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(*n as f32 / top as f32))
                                    .rounded_full()
                                    .bg(tone),
                            ),
                    )
            }));

        // Waterfall: each recent turn on its own time axis, newest first.
        let waterfall = div().flex().flex_col().gap(px(10.)).children(
            turns
                .iter()
                .rev()
                .filter(|t| !t.calls.is_empty())
                .take(8)
                .map(|t| {
                    let span = (t.end - t.start).max(1) as f32;
                    let track = div()
                        .relative()
                        .h(px(14.))
                        .w_full()
                        .rounded(px(3.))
                        .bg(pal.muted)
                        .children(t.calls.iter().enumerate().map(|(i, c)| {
                            let left = (c.start - t.start) as f32 / span;
                            let w = ((c.end - c.start) as f32 / span).max(0.012);
                            let tone = if c.ok == Some(false) {
                                pal.error
                            } else {
                                tool_tone(&pal, &c.name)
                            };
                            let text = format!(
                                "{} · {}{}",
                                c.name,
                                dur(c.end - c.start),
                                if c.summary.is_empty() {
                                    String::new()
                                } else {
                                    format!(
                                        "\n{}",
                                        crate::cards::shorten_cmd(&c.summary, &root)
                                            .chars()
                                            .take(120)
                                            .collect::<String>()
                                    )
                                }
                            );
                            div()
                                .id(SharedString::from(format!("wf-{}-{i}", t.n)))
                                .absolute()
                                .top(px(2.))
                                .h(px(10.))
                                .left(relative(left.min(0.99)))
                                .w(relative(w.min(1. - left.min(0.99))))
                                .rounded(px(2.))
                                .bg(tone)
                                .opacity(0.85)
                                .hover(|s| s.opacity(1.))
                                .tooltip(tip(text))
                        }));
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .flex()
                                .justify_between()
                                .text_size(px(crate::theme::text::XS))
                                .text_color(pal.muted_fg)
                                .child(format!("Turn {}", t.n))
                                .child(format!(
                                    "{} call{} · {}",
                                    t.calls.len(),
                                    if t.calls.len() == 1 { "" } else { "s" },
                                    dur(t.end - t.start)
                                )),
                        )
                        .child(track)
                }),
        );
        let legend = div()
            .flex()
            .flex_wrap()
            .gap(px(10.))
            .text_size(px(crate::theme::text::XS))
            .text_color(pal.muted_fg)
            .children(
                [
                    ("Shell", pal.warning_fg),
                    ("Edit", pal.success),
                    ("Read", pal.info),
                    ("Other", pal.primary),
                    ("Failed", pal.error),
                ]
                .map(|(l, c)| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(div().size(px(8.)).rounded(px(2.)).bg(c))
                        .child(l)
                }),
            );

        let mut slow: Vec<&&Call> = calls.iter().collect();
        slow.sort_by_key(|c| std::cmp::Reverse(c.end - c.start));
        let slowest = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(slow.into_iter().take(5).map(|c| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(crate::theme::text::SM))
                    .child(
                        div()
                            .flex_none()
                            .size(px(8.))
                            .rounded(px(2.))
                            .bg(tool_tone(&pal, &c.name)),
                    )
                    .child(div().flex_none().child(c.name.clone()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(pal.muted_fg)
                            .font_family(crate::theme::mono())
                            .child(crate::cards::shorten_cmd(&c.summary, &root)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::MEDIUM)
                            .child(dur(c.end - c.start)),
                    )
            }));

        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .p_4()
            .child(tiles)
            .child(section(&pal, "By tool", by_tool))
            .child(section(
                &pal,
                "Turns",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(waterfall)
                    .child(legend),
            ))
            .child(section(&pal, "Slowest calls", slowest))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeline::ToolItem;

    fn msg(role: Role, at: i64) -> Item {
        Item::Msg {
            role,
            text: String::new(),
            at,
            prepared: Default::default(),
            key: 0,
        }
    }

    fn tool(at: i64) -> Item {
        Item::Tool(ToolItem {
            call_id: format!("c{at}"),
            name: "Bash".into(),
            summary: String::new(),
            input_json: String::new(),
            ok: Some(true),
            output: None,
            expanded: false,
            show_all: false,
            started_at: at,
            finished_at: Some(at + 1),
        })
    }

    #[core::prelude::v1::test]
    fn page_starting_mid_turn_keeps_thread_numbers() {
        let items = [
            msg(Role::Assistant, 1),
            tool(2),
            msg(Role::User, 3),
            tool(4),
            msg(Role::User, 5),
        ];
        let n: Vec<usize> = turns_of(&items, 3).iter().map(|t| t.n).collect();
        assert_eq!(n, [3, 4, 5]);
        let n: Vec<usize> = turns_of(&items[2..], 0).iter().map(|t| t.n).collect();
        assert_eq!(n, [1, 2]);
    }
}
