//! The right dock's Inspector tabs. Overview holds the thread's facts plus cost per turn;
//! Activity shows what the agent did, built from the timeline's tool calls; Diff opens the diff
//! panel in the dock's place.

use gpui_kit::component::tab::TabBar;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::*;
use tern_protocol::{Role, Thread, Usage};

use crate::TernApp;
use crate::settings::InspectorTab;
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

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn turns_of(items: &[Item]) -> Vec<TurnCalls> {
    let now = now_ms();
    let mut out: Vec<TurnCalls> = Vec::new();
    for it in items {
        match it {
            Item::Msg {
                role: Role::User,
                at,
                ..
            } => out.push(TurnCalls {
                n: out.len() + 1,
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
                    out.push(TurnCalls {
                        n: 1,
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

pub(crate) fn section(pal: &Palette, label: &str, body: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.muted_fg)
                .child(label.to_uppercase()),
        )
        .child(body)
}

fn tile(pal: &Palette, label: &str, value: String, tone: Option<Hsla>) -> Div {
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
                .text_size(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tone.unwrap_or(pal.foreground))
                .child(value),
        )
        .child(
            div()
                .text_size(px(11.))
                .text_color(pal.muted_fg)
                .truncate()
                .child(label.to_owned()),
        )
}

fn tip(text: String) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |window, cx| Tooltip::new(text.clone()).build(window, cx)
}

impl TernApp {
    /// Overview / Activity / Diff, in the dock's header.
    pub(crate) fn render_inspector_tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        const TABS: [InspectorTab; 3] = [
            InspectorTab::Overview,
            InspectorTab::Activity,
            InspectorTab::Files,
        ];
        let ix = if self.diff.open {
            TABS.len()
        } else {
            TABS.iter()
                .position(|t| *t == self.settings.inspector_tab)
                .unwrap_or(0)
        };
        TabBar::new("inspector-tabs")
            .underline()
            .selected_index(ix)
            .child("Overview")
            .child("Activity")
            .child("Files")
            .child("Diff")
            .on_click(cx.listener(|app, ix: &usize, window, cx| {
                let Some(tab) = TABS.get(*ix).copied() else {
                    if !app.diff.open {
                        app.toggle_diff(window, cx);
                    }
                    return;
                };
                app.settings.inspector_tab = tab;
                if app.diff.open {
                    app.toggle_diff(window, cx);
                }
                app.files_sync(cx);
                app.save_settings();
                cx.notify();
            }))
            .into_any_element()
    }

    /// Back from the diff panel to the Inspector tab it came from.
    pub(crate) fn close_diff_to_inspector(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.details_open = true;
        if self.diff.open {
            self.toggle_diff(window, cx);
        }
        self.save_settings();
        cx.notify();
    }

    /// Cost of the thread: the total, tokens, and a column per turn (hover for the turn). Turns
    /// from before usage was stored fall back to what this session saw.
    pub(crate) fn render_cost(&self, t: &Thread, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pal = palette(cx);
        let per_turn: Vec<(usize, &Usage, bool)> = self
            .turns
            .iter()
            .enumerate()
            .filter_map(|(i, tr)| tr.usage.as_ref().map(|u| (i + 1, u, tr.ok == Some(false))))
            .collect();
        let (input, output, total, n) = if per_turn.is_empty() {
            let (u, n) = self.usage_sum.get(&t.id)?;
            (u.input_tokens, u.output_tokens, u.cost_usd, *n)
        } else {
            per_turn
                .iter()
                .fold((0, 0, 0., 0), |(i, o, c, n), (_, u, _)| {
                    (
                        i + u.input_tokens,
                        o + u.output_tokens,
                        c + u.cost_usd,
                        n + 1,
                    )
                })
        };
        let max = per_turn
            .iter()
            .map(|(_, u, _)| u.cost_usd)
            .fold(0., f64::max)
            .max(1e-9);
        // The last 32 turns, oldest on the left.
        let shown = &per_turn[per_turn.len().saturating_sub(32)..];
        let first = shown.first().map_or(1, |s| s.0);
        let last = shown.last().map_or(1, |s| s.0);
        let columns = (!shown.is_empty()).then(|| {
            div()
                .flex()
                .items_end()
                .gap(px(4.))
                .h(px(56.))
                .w_full()
                .border_b_1()
                .border_color(pal.border)
                .children(shown.iter().map(|(n, u, failed)| {
                    let h = (u.cost_usd / max).clamp(0.04, 1.) as f32;
                    let text = format!(
                        "Turn {n} · {} · in {} · out {}",
                        crate::shell::cost(u.cost_usd),
                        crate::tokens(u.input_tokens),
                        crate::tokens(u.output_tokens)
                    );
                    // A full-height slot per turn, so cheap turns still have a target to hover.
                    div()
                        .id(("cost-bar", *n))
                        .flex_1()
                        .max_w(px(16.))
                        .h_full()
                        .flex()
                        .items_end()
                        .rounded_t(px(3.))
                        .hover(|s| s.bg(pal.muted))
                        .tooltip(tip(text))
                        .child(
                            div()
                                .w_full()
                                .h(relative(h))
                                .rounded_t(px(3.))
                                .bg(if *failed { pal.error } else { pal.primary }),
                        )
                }))
        });
        let chart = columns.map(|c| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .pt(px(4.))
                .child(c)
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .text_size(px(10.5))
                        .text_color(pal.muted_fg)
                        .child(format!("Turn {first}"))
                        .child(format!("Turn {last}")),
                )
        });
        let body = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(22.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(crate::shell::cost(total)),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(pal.muted_fg)
                            .child(format!("{n} turn{}", if n == 1 { "" } else { "s" })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .text_size(px(12.))
                    .text_color(pal.muted_fg)
                    .child(format!("In {}", crate::tokens(input)))
                    .child(format!("Out {}", crate::tokens(output))),
            )
            .children(chart)
            .children(self.render_context_bar(&t.id, cx));
        Some(section(&pal, "Cost", body).into_any_element())
    }

    /// What the agent did: totals, calls by tool, a waterfall per turn and the slowest calls.
    pub(crate) fn render_activity(&self, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let root = self.project_root();
        let turns = turns_of(&self.tl.items);
        let calls: Vec<&Call> = turns.iter().flat_map(|t| &t.calls).collect();
        if calls.is_empty() {
            return div()
                .p_4()
                .text_size(px(13.))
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
                            .text_size(px(12.))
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
                                .text_size(px(11.5))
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
            .text_size(px(11.))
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
                    .text_size(px(12.))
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
