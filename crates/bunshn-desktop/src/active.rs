//! The strip above the message box: the selected thread's sub-threads that work or wait for the
//! user, which their cards in the chat lose sight of as it goes on. Threads that need the user
//! come first, those further down too, and what they ask is answered here. More rows than fit fold
//! into one line that opens to a scrolling list; the first that wait keep their rows.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use bunshn_client::asks::{Tree, waited};
use bunshn_client::words::{describe, ended_verb, one_line, shorten};
use bunshn_protocol::{Thread, ThreadId, ThreadStatus};
use gpui_kit::component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::below::way;
use crate::sidebar::{icon, spinner};
use crate::subthread::{result_line, turn_label};
use crate::theme::{palette, text};
use crate::timeline::{Row, ToolItem, hash, now_ms};

/// How long a thread whose turn ended stays, so one that starts again does not jump out and in.
const LINGER: Duration = Duration::from_secs(2);
const ROW_H: f32 = 28.;
/// The most rows shown without folding.
const MAX_ROWS: usize = 3;
/// Height the header, some chat and the message box keep before the strip gets rows.
const KEPT_H: f32 = 460.;

#[derive(Default)]
pub(crate) struct Strip {
    held: HashMap<ThreadId, Held>,
    /// What the user chose, for as long as the app runs: open (`true`) or folded (`false`).
    choice: Option<bool>,
    scroll: UniformListScrollHandle,
}

struct Held {
    /// The status it was last active in.
    status: ThreadStatus,
    /// When it leaves, once its turn ended.
    until: Option<Instant>,
}

#[derive(Clone, PartialEq, Debug)]
struct Active {
    id: ThreadId,
    status: ThreadStatus,
    ended: bool,
}

impl Strip {
    /// The threads to show of `kids` (oldest first), those that need the user first; and whether
    /// one just ended its turn, so the caller looks again after [`LINGER`].
    fn update(&mut self, kids: &[(ThreadId, ThreadStatus)], now: Instant) -> (Vec<Active>, bool) {
        let mut just_ended = false;
        let mut held = HashMap::new();
        let mut out = Vec::new();
        for (id, status) in kids {
            let next = if *status != ThreadStatus::Idle {
                Held {
                    status: *status,
                    until: None,
                }
            } else {
                let Some(mut h) = self.held.remove(id) else {
                    continue;
                };
                let until = *h.until.get_or_insert_with(|| {
                    just_ended = true;
                    now + LINGER
                });
                if now >= until {
                    continue;
                }
                h
            };
            out.push(Active {
                id: id.clone(),
                status: next.status,
                ended: next.until.is_some(),
            });
            held.insert(id.clone(), next);
        }
        self.held = held;
        out.sort_by_key(|a| a.status != ThreadStatus::NeedsYou);
        (out, just_ended)
    }
}

#[derive(PartialEq, Debug)]
enum Shape {
    /// One row each.
    Rows,
    /// The summary line alone.
    Folded,
    /// The summary line over a list that scrolls.
    Open,
}

/// How `count` threads show when `fit` rows may show unasked.
fn shape(count: usize, fit: usize, choice: Option<bool>) -> Shape {
    match choice {
        Some(false) => Shape::Folded,
        _ if count <= fit => Shape::Rows,
        Some(true) => Shape::Open,
        None => Shape::Folded,
    }
}

/// How many rows fit a chat column `height` tall without crowding it.
fn rows_that_fit(height: f32) -> usize {
    (((height - KEPT_H) / ROW_H).max(0.) as usize).min(MAX_ROWS)
}

/// `3 threads working, 1 needs you`.
fn summary(working: usize, needs: usize) -> String {
    let threads = |n: usize| if n == 1 { "thread" } else { "threads" };
    let needs_word = if needs == 1 { "needs" } else { "need" };
    match (working, needs) {
        (w, 0) => format!("{w} {} working", threads(w)),
        (0, n) => format!("{n} {} {needs_word} you", threads(n)),
        (w, n) => format!("{w} {} working, {n} {needs_word} you", threads(w)),
    }
}

fn dot(color: Hsla) -> AnyElement {
    div()
        .flex_none()
        .size(px(8.))
        .rounded_full()
        .bg(color)
        .into_any_element()
}

impl BunshnApp {
    /// The strip, or nothing when no sub-thread is active.
    pub(crate) fn render_active(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let waiting = self.waiting_here();
        let kids: Vec<_> = self
            .kid_threads()
            .into_iter()
            .filter(|t| !crate::flow::is_side(t))
            .map(|t| (t.id.clone(), t.status))
            .collect();
        let (active, just_ended) = self.active.update(&kids, Instant::now());
        if just_ended {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(LINGER).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            })
            .detach();
        }
        // Those that wait come before, each with its request.
        let answered = |a: &Active| a.ended && a.status == ThreadStatus::NeedsYou;
        let others = active.into_iter();
        let others = others.filter(|a| !waiting.contains(&a.id) && !answered(a));
        let active: Vec<Active> = (waiting.iter())
            .map(|id| Active {
                id: id.clone(),
                status: ThreadStatus::NeedsYou,
                ended: false,
            })
            .chain(others)
            .collect();
        let reads = self.below.open.is_some();
        if active.is_empty() && !reads {
            return None;
        }
        let pal = palette(cx);
        let terminal = if self.term_open {
            self.settings.terminal_height
        } else {
            0.
        };
        let height = window.viewport_size().height.as_f32() - terminal;
        let count = active.len();
        let fit = rows_that_fit(height);
        let shape = shape(count, fit, self.active.choice);
        let needs = active
            .iter()
            .filter(|a| a.status == ThreadStatus::NeedsYou)
            .count();
        // Folding by hand: on the first row, or the summary line's whole width.
        let fold = |open: bool| {
            icon(if open {
                "chevron-down"
            } else {
                "chevron-right"
            })
        };
        let strip = div()
            .id("active-threads")
            .flex()
            .flex_col()
            .flex_none()
            .mb(px(6.))
            .rounded(px(10.))
            .border_1()
            .border_color(if needs > 0 || reads {
                pal.warning
            } else {
                pal.border
            })
            .overflow_hidden()
            .text_size(px(text::MD));
        if let Some(open) = self.render_ask_open(height * 0.5, cx) {
            return Some(strip.child(open).into_any_element());
        }
        // The first that wait keep their rows when it is folded.
        let kept = waiting.len().min(MAX_ROWS);
        let line = |open: bool, cx: &mut Context<Self>| {
            let kept = if open { 0 } else { kept };
            let needs = needs - kept;
            let words = match (count - kept - needs, needs, kept) {
                (0, n, 1..) => format!("{n} more need{} you", if n == 1 { "s" } else { "" }),
                (working, n, _) => summary(working, n),
            };
            div()
                .id("active-summary")
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(ROW_H))
                .px_3()
                .cursor_pointer()
                .hover(|s| s.bg(pal.card))
                .child(if needs > 0 {
                    dot(pal.warning)
                } else {
                    spinner(&pal, 13.)
                })
                .child(div().min_w_0().flex_1().truncate().child(words))
                .child(fold(open).text_color(pal.muted_fg))
                .on_click(cx.listener(move |app, _, _, cx| {
                    app.active.choice = Some(!open);
                    cx.notify();
                }))
        };
        Some(match shape {
            Shape::Rows => strip
                .children(
                    active
                        .iter()
                        .enumerate()
                        .map(|(ix, a)| self.render_active_row(a, Some(ix == waiting.len()), cx)),
                )
                .into_any_element(),
            Shape::Folded => {
                let rows = active[..kept].iter();
                let rows: Vec<_> = rows.map(|a| self.render_active_row(a, None, cx)).collect();
                strip
                    .children(rows)
                    .when(count > kept, |d| d.child(line(false, cx)))
                    .into_any_element()
            }
            Shape::Open => {
                // A fifth of the window, at least two rows.
                let max = (height * 0.2).clamp(ROW_H * 2., ROW_H * 6.);
                let list_h = max.min(ROW_H * count as f32);
                let header = line(true, cx);
                let list = uniform_list(
                    "active-list",
                    count,
                    cx.processor(
                        move |app: &mut Self, range: std::ops::Range<usize>, _, cx| {
                            range
                                .filter_map(|ix| active.get(ix))
                                .map(|a| app.render_active_row(a, None, cx))
                                .collect::<Vec<_>>()
                        },
                    ),
                )
                .track_scroll(&self.active.scroll)
                .h(px(list_h));
                strip.child(header).child(list).into_any_element()
            }
        })
    }

    /// One thread: state, title, what it does, how long, and the ways to it. `fold`: a row of the
    /// unfolded strip, the first of which folds it.
    fn render_active_row(
        &self,
        a: &Active,
        fold: Option<bool>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let Some(t) = self.threads.iter().find(|t| t.id == a.id) else {
            return div().into_any_element();
        };
        let shown = !self.settings.quiet_projects.contains(&t.project_id);
        if a.status == ThreadStatus::NeedsYou && shown {
            return self.render_waiting_row(t, cx);
        }
        let key = hash(&t.id.0) as usize;
        let needs = a.status == ThreadStatus::NeedsYou;
        let tl = self.kids.tl.get(&t.id);
        let root = self.thread_dir(t);
        // The words of its card: what it asks, or the step it is on.
        let doing = match tl {
            Some(tl) if needs => {
                tl.pending_approval()
                    .map_or_else(String::new, |a| match a.questions.first() {
                        Some(q) => one_line(&q.question),
                        None => one_line(&shorten(&a.summary, &root)),
                    })
            }
            Some(tl) if !a.ended => {
                result_line(tl, true, |tool: &ToolItem| {
                    let d = describe(&tool.name, &tool.summary, &tool.input_json, &root, &|id| {
                        self.thread_label(id)
                    });
                    let verb = tool.ok.map_or(d.verb_run, |ok| ended_verb(d.verb, ok));
                    format!("{verb} {}", d.target)
                })
                .0
            }
            _ => String::new(),
        };
        // The latest turn alone: a row says no turn number.
        let turns = self.kids.turns.get(&t.id).map_or(&[][..], Vec::as_slice);
        let latest = &turns[turns.len().saturating_sub(1)..];
        let when = turn_label(latest, !a.ended, now_ms());
        let card = self
            .tl_rows
            .iter()
            .position(|r| r.row == Row::Kid(hash(&t.id.0)));
        let (go, open) = (t.id.clone(), t.id.clone());
        let muted = |s: String| {
            div()
                .truncate()
                .text_size(px(text::SM))
                .text_color(pal.muted_fg)
                .child(s)
        };
        div()
            .id(("active", key))
            .flex()
            .items_center()
            .gap(px(8.))
            .w_full()
            .h(px(ROW_H))
            .px_3()
            .cursor_pointer()
            .hover(|s| s.bg(pal.card))
            .on_click(
                cx.listener(move |app, _, window, cx| app.open_thread(open.clone(), window, cx)),
            )
            .child(if needs {
                dot(pal.warning)
            } else {
                spinner(&pal, 13.)
            })
            .child(
                div()
                    .min_w_0()
                    // Half the row at most, when something follows it.
                    .when(!doing.is_empty(), |d| d.max_w(relative(0.5)))
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(t.title.clone()),
            )
            .child(muted(doing).flex_1().min_w_0())
            .children((!when.is_empty()).then(|| muted(when).flex_none()))
            .child(
                Button::new(("active-card", key))
                    .icon(icon("arrow-up"))
                    .ghost()
                    .xsmall()
                    .tooltip("Show in chat")
                    .on_click(cx.listener(move |app, _, _, cx| {
                        cx.stop_propagation();
                        if let Some(item_ix) = card {
                            app.tl_list.scroll_to(ListOffset {
                                item_ix,
                                offset_in_item: px(0.),
                            });
                            cx.notify();
                        }
                    })),
            )
            .child(
                Button::new(("active-open", key))
                    .icon(icon("maximize-2"))
                    .ghost()
                    .xsmall()
                    .tooltip("Open sub-thread")
                    .on_click(cx.listener(move |app, _, window, cx| {
                        cx.stop_propagation();
                        app.open_thread(go.clone(), window, cx)
                    })),
            )
            .when_some(fold, |d, first| {
                // Every row keeps the fold button's place, so the others line up.
                let slot = div().flex_none().w(px(20.));
                d.child(if first {
                    slot.child(
                        Button::new("active-fold")
                            .icon(icon("chevron-down"))
                            .ghost()
                            .xsmall()
                            .tooltip("Fold")
                            .on_click(cx.listener(|app, _, _, cx| {
                                cx.stop_propagation();
                                app.active.choice = Some(false);
                                cx.notify();
                            })),
                    )
                } else {
                    slot
                })
            })
            .into_any_element()
    }
}

impl BunshnApp {
    /// A thread below the open one that asks something: who, the first line of it and for how
    /// long. All of it, and the buttons, come with "Answer".
    fn render_waiting_row(&self, t: &Thread, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let key = hash(&t.id.0) as usize;
        let path = Tree::new(&self.threads).path(&t.id, self.selected.as_ref(), &self.projects);
        let line = self.first_line(&t.id);
        let age = line.and_then(|l| waited(&l.id, now_ms()));
        let id = t.id.clone();
        let id2 = t.id.clone();
        let quiet = |s: String| {
            div()
                .truncate()
                .text_size(px(text::SM))
                .text_color(pal.muted_fg)
                .child(s)
        };
        div()
            .id(("waiting", key))
            .debug_selector(|| format!("waiting-{}", t.id.0))
            .flex()
            .items_center()
            .gap(px(8.))
            .w_full()
            .h(px(ROW_H))
            .px_3()
            .cursor_pointer()
            .hover(|s| s.bg(pal.card))
            .on_click(cx.listener(move |app, _, _, cx| app.show_first_of(&id, cx)))
            .child(dot(pal.warning_fg))
            .child(way(&path, &pal).max_w(relative(0.55)).flex_shrink(1.))
            .child(
                quiet(line.map_or_else(String::new, |l| match l.command {
                    true => format!("$ {}", l.what),
                    false => l.what.clone(),
                }))
                .when(line.is_some_and(|l| l.command), |d| {
                    d.font_family(crate::theme::mono())
                })
                .flex_1()
                .min_w_0(),
            )
            .children(age.map(|s| quiet(s).flex_none()))
            .child(
                Button::new(("answer", key))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child("Answer")
                            .child(icon("chevron-up")),
                    )
                    .ghost()
                    .xsmall()
                    .text_color(pal.primary)
                    .on_click(cx.listener(move |app, _, _, cx| {
                        cx.stop_propagation();
                        app.show_first_of(&id2, cx)
                    })),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use bunshn_protocol::{ThreadId, ThreadStatus};

    use super::{LINGER, Shape, Strip, rows_that_fit, shape, summary};
    use ThreadStatus::{Idle, NeedsYou, Working};

    fn shown(s: &mut Strip, now: Instant, kids: &[(&str, ThreadStatus)]) -> (String, bool) {
        let kids: Vec<_> = kids
            .iter()
            .map(|(id, status)| (ThreadId((*id).into()), *status))
            .collect();
        let (active, ended) = s.update(&kids, now);
        let ids: Vec<_> = active.iter().map(|a| a.id.0.as_str()).collect();
        (ids.join(" "), ended)
    }

    #[core::prelude::v1::test]
    fn active_threads_show_those_that_need_you_first() {
        let mut s = Strip::default();
        let kids = [("a", Working), ("b", Idle), ("c", NeedsYou), ("d", Working)];
        assert_eq!(
            shown(&mut s, Instant::now(), &kids),
            ("c a d".into(), false)
        );
    }

    #[core::prelude::v1::test]
    fn an_ended_thread_stays_a_moment_and_comes_back_without_a_gap() {
        let mut s = Strip::default();
        let t0 = Instant::now();
        let after = |ms| t0 + Duration::from_millis(ms);
        shown(&mut s, t0, &[("a", Working), ("b", Working)]);
        let ended = [("a", Idle), ("b", Working)];
        assert_eq!(shown(&mut s, after(100), &ended), ("a b".into(), true));
        // Drawn again meanwhile: no second wake-up.
        assert_eq!(shown(&mut s, after(900), &ended), ("a b".into(), false));
        // It starts again, ends again, and gets the full time once more.
        shown(&mut s, after(1000), &[("a", Working), ("b", Working)]);
        assert_eq!(shown(&mut s, after(5000), &ended), ("a b".into(), true));
        let gone = after(5000) + LINGER;
        assert_eq!(shown(&mut s, gone, &ended), ("b".into(), false));
        // A thread that was never seen active does not show, nor one that left the parent.
        assert_eq!(shown(&mut s, gone, &[("a", Idle)]), ("".into(), false));
    }

    #[core::prelude::v1::test]
    fn more_rows_than_fit_fold_and_the_users_choice_holds() {
        assert_eq!(shape(3, 3, None), Shape::Rows);
        assert_eq!(shape(4, 3, None), Shape::Folded);
        assert_eq!(shape(4, 3, Some(true)), Shape::Open);
        assert_eq!(shape(2, 3, Some(true)), Shape::Rows);
        assert_eq!(shape(1, 3, Some(false)), Shape::Folded);
        // A low window gets fewer rows, a very low one the summary alone.
        assert_eq!(rows_that_fit(900.), 3);
        assert_eq!(rows_that_fit(520.), 2);
        assert_eq!(rows_that_fit(300.), 0);
        assert_eq!(shape(1, 0, None), Shape::Folded);
        assert_eq!(summary(5, 0), "5 threads working");
        assert_eq!(summary(4, 1), "4 threads working, 1 needs you");
        assert_eq!(summary(0, 2), "2 threads need you");
    }
}
