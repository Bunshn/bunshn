//! The open thread's pull request: its card in the Session tab with the checks, the tab with the
//! end of a check's log, the line in a sub-thread's card, and the message about failing checks.

use std::time::Duration;

use bunshn_client::words::fmt_secs;
use bunshn_protocol::{
    CheckCounts, CheckRun, CheckState, MessageTo, PrInfo, PrState, PullRequestDetails, Request,
    Response, Thread, ThreadId,
};
use gpui_kit::component::{
    Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    input::{Textarea, TextareaState},
    notification::Notification,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::cards::glyph;
use crate::linked_image::open_web;
use crate::prefs::Page;
use crate::settings::PanelTab;
use crate::sidebar::{icon, spinner};
use crate::theme::{self, Palette, palette, text};
use crate::timeline::now_ms;

/// How often checks that run are looked at, while their thread is open.
const LOOK: Duration = Duration::from_secs(30);
/// Passed checks are one row from more than this on.
const FOLD: usize = 5;
/// The most rows of one kind.
const ROWS: usize = 50;

#[derive(Default)]
pub(crate) struct Pull {
    /// What the host said of the open thread's pull request.
    details: Option<PullRequestDetails>,
    /// Being asked, with the number of the look it is; an answer to another one is late.
    asking: Option<u64>,
    looks: u64,
    /// A push starts checks a moment later: look once more.
    again: bool,
    /// The passed checks are unfolded.
    passed: bool,
    pub log: Option<Log>,
}

/// What the Log tab shows.
pub(crate) struct Log {
    name: String,
    url: Option<String>,
    text: Entity<TextareaState>,
}

/// Icon and colour of a pull request: red while a check fails.
pub(crate) fn badge(pr: &PrInfo, pal: &Palette) -> (&'static str, Hsla) {
    let (glyph, tone) = crate::git::pr_badge(pr.state);
    let fails = pr.state == PrState::Open && pr.checks.is_some_and(|c| c.failed > 0);
    (glyph, if fails { pal.error_fg } else { tone.color(pal) })
}

/// How the checks stand, in a few words.
pub(crate) fn says(pr: &PrInfo) -> Option<String> {
    match pr.state {
        PrState::Open => pr.checks.map(count_words),
        PrState::Merged => Some("Merged".into()),
        PrState::Closed => Some("Closed".into()),
    }
}

fn checks(n: u32) -> String {
    format!("{n} check{}", if n == 1 { "" } else { "s" })
}

fn count_words(c: CheckCounts) -> String {
    let all = checks(c.failed + c.running + c.passed);
    match (c.failed, c.running) {
        (0, 0) => all,
        (0, n) => format!("{n} of {all} running"),
        (n, _) => format!("{n} of {all} failed"),
    }
}

fn state_mark(state: CheckState, pal: &Palette) -> AnyElement {
    let (name, colour) = match state {
        CheckState::Running => return spinner(pal, theme::glyph::MD),
        CheckState::Failed => ("circle-x", pal.error_fg),
        CheckState::Passed => ("circle-check", pal.success_fg),
        CheckState::Skipped => ("circle-slash", pal.muted_fg),
    };
    glyph(name, theme::glyph::MD, colour).into_any_element()
}

/// How long it took, or takes so far.
fn took(c: &CheckRun, now: i64) -> Option<String> {
    let end = match c.state {
        CheckState::Running => now,
        _ => c.finished_at?,
    };
    let secs = (end - c.started_at?) / 1000;
    (secs > 0).then(|| fmt_secs(secs))
}

fn fix_label(failed: u32) -> &'static str {
    match failed {
        1 => "Fix failing check",
        _ => "Fix failing checks",
    }
}

fn row(mark: AnyElement, says: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .min_h(px(26.))
        .mx(px(-6.))
        .px(px(6.))
        .rounded(px(5.))
        .text_size(px(text::MD))
        .child(div().flex_none().w(px(14.)).child(mark))
        .child(div().flex_1().min_w_0().truncate().child(says))
}

impl BunshnApp {
    /// Look at the open thread's pull request, unless what is known of it is what the thread says.
    pub(crate) fn pull_sync(&mut self, cx: &mut Context<Self>) {
        let pr = self.selected_thread().and_then(|t| t.pr.as_ref());
        let Some(pr) = pr else {
            self.pull.details = None;
            return;
        };
        let same = |d: &PullRequestDetails| {
            (&d.url, d.state, d.counts()) == (&pr.url, pr.state, pr.checks)
        };
        let known = self.pull.details.as_ref().is_some_and(same);
        if !known && self.pull.asking.is_none() {
            self.pull_look(cx);
        }
    }

    /// A sign-in changed: it may show now what could not be seen.
    pub(crate) fn pull_signed_in(&mut self, cx: &mut Context<Self>) {
        let hidden = self.pull.details.as_ref();
        if hidden.is_some_and(|d| d.missing.is_some()) {
            self.pull_look(cx);
        }
    }

    /// Commits went out: the checks begin again.
    pub(crate) fn pull_pushed(&mut self, cx: &mut Context<Self>) {
        self.fetch_git(cx);
        if self.selected_thread().is_some_and(|t| t.pr.is_some()) {
            self.pull.again = true;
            self.pull_look(cx);
        }
    }

    fn pull_look(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone().filter(|_| self.connected()) else {
            return;
        };
        self.pull.looks += 1;
        let look = self.pull.looks;
        self.pull.asking = Some(look);
        let req = Request::GetPullRequest {
            thread_id: id.clone(),
        };
        self.request(req, cx, move |app, reply, cx| {
            if app.selected.as_ref() != Some(&id) || app.pull.asking != Some(look) {
                return;
            }
            app.pull.asking = None;
            // Not reached: what was known stays, and the next look may do better.
            if let Some(Ok(Response::PullRequestDetails(d))) = reply {
                app.pull.details = Some(d);
                cx.notify();
            }
            let runs = |d: &PullRequestDetails| d.counts().is_some_and(|c| c.running > 0);
            let runs = app.pull.details.as_ref().is_some_and(runs);
            if runs || std::mem::take(&mut app.pull.again) {
                app.pull_later(id, look, cx);
            }
        });
    }

    fn pull_later(&self, id: ThreadId, look: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LOOK).await;
            this.update(cx, |app, cx| {
                if app.selected.as_ref() == Some(&id) && app.pull.looks == look {
                    app.pull_look(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Show the end of a check's log, or its page where the host gives none.
    fn open_check(&mut self, c: &CheckRun, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(id), url, name) = (self.selected.clone(), c.url.clone(), c.name.clone()) else {
            return;
        };
        let page = move |window: &mut Window, cx: &mut App| {
            if !url.as_ref().is_some_and(|u| open_web(u, cx)) {
                let note = Notification::info("The host gives no log of this check");
                window.push_notification(note, cx);
            }
        };
        let Some(log) = c.log.clone() else {
            return page(window, cx);
        };
        let url = c.url.clone();
        let req = Request::GetCheckLog {
            thread_id: id.clone(),
            log,
        };
        self.request_in(req, window, cx, move |app, reply, window, cx| {
            if app.selected.as_ref() != Some(&id) {
                return;
            }
            match reply {
                Some(Ok(Response::CheckLog(Some(end)))) => {
                    let text = cx.new(|cx| {
                        let last = end.len();
                        let mut t = TextareaState::new(window, cx).default_value(end);
                        t.set_selected_range(last..last, cx);
                        t
                    });
                    app.pull.log = Some(Log { name, url, text });
                    app.set_panel_tab(PanelTab::Log, window, cx);
                }
                Some(Ok(_)) => page(window, cx),
                other => app.on_reply(other, cx),
            }
        });
    }

    /// Put a message about the checks that fail into the box of `id`, and open that thread.
    fn fix_checks(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        if self.fixing.is_some() {
            return;
        }
        self.fixing = Some(id.clone());
        cx.notify();
        let from = self.selected.clone();
        let req = Request::PrepareCheckFix {
            thread_id: id.clone(),
        };
        self.request_in(req, window, cx, move |app, reply, window, cx| {
            app.fixing = None;
            match reply {
                Some(Ok(Response::CheckFix { text, files })) => {
                    // Gone elsewhere meanwhile: the message waits in its box.
                    if app.selected == from && from.as_ref() != Some(&id) {
                        app.open_thread(id.clone(), window, cx);
                    }
                    app.add_typed(&MessageTo::Thread(id.clone()), &text, &files, window, cx);
                    if app.selected.as_ref() == Some(&id) {
                        app.input.update(cx, |i, cx| i.focus(window, cx));
                    }
                }
                Some(Err(e)) => window.push_notification(Notification::error(e), cx),
                other => app.on_reply(other, cx),
            }
            cx.notify();
        });
    }

    fn fix_button(&self, key: u64, id: &ThreadId, failed: u32, cx: &mut Context<Self>) -> Button {
        let id = id.clone();
        let busy = self.fixing.as_ref() == Some(&id);
        Button::new(("fix-checks", key as usize))
            .primary()
            .small()
            .icon(icon("hammer"))
            .label(if busy {
                "Reading the logs\u{2026}"
            } else {
                fix_label(failed)
            })
            .disabled(self.fixing.is_some())
            .tooltip("Writes a message with the logs. You send it.")
            .on_click(cx.listener(move |app, _, window, cx| {
                cx.stop_propagation();
                app.fix_checks(id.clone(), window, cx)
            }))
    }

    /// The Session tab's card of the pull request.
    pub(crate) fn render_pull(&self, t: &Thread, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pr = t.pr.as_ref()?;
        let pal = palette(cx);
        let d = self.pull.details.as_ref().filter(|d| d.url == pr.url);
        // Its checks say below what fails: only the sidebar has just the number to turn red.
        let (name, tone) = crate::git::pr_badge(pr.state);
        let colour = tone.color(&pal);
        let title = d.map(|d| d.title.clone()).filter(|t| !t.is_empty());
        let url = pr.url.clone();
        let head = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(glyph(name, theme::glyph::MD, colour))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(title.unwrap_or_else(|| "Pull request".into())),
            )
            .children(pr.number.map(|n| {
                div()
                    .flex_none()
                    .font_weight(FontWeight::NORMAL)
                    .text_color(pal.muted_fg)
                    .child(format!("#{n}"))
            }))
            .child(div().flex_1())
            .child(
                Button::new("pull-web")
                    .ghost()
                    .xsmall()
                    .icon(icon("external-link"))
                    .tooltip("Open on the web")
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        open_web(&url, cx);
                    }),
            );
        let body = self.render_pull_body(t, pr, d, cx);
        let summary = says(pr).unwrap_or_default();
        let card = self.card("pull", head, summary, true, body, cx);
        let card = div().debug_selector(|| "pull".into()).child(card);
        Some(card.into_any_element())
    }

    fn render_pull_body(
        &self,
        t: &Thread,
        pr: &PrInfo,
        d: Option<&PullRequestDetails>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let small = |s: String| {
            div()
                .text_size(px(text::SM))
                .text_color(pal.muted_fg)
                .child(s)
        };
        let base = d.map(|d| d.base.as_str()).filter(|b| !b.is_empty());
        let into = match (pr.state, base) {
            (PrState::Merged, Some(b)) => Some(format!("Merged into {b}")),
            (PrState::Merged, None) => Some("Merged".into()),
            (PrState::Closed, _) => Some("Closed".into()),
            (PrState::Open, b) => b.map(|b| format!("into {b}")),
        };
        let draft = d.is_some_and(|d| d.draft && pr.state == PrState::Open);
        let into = into.map(|s| {
            if draft {
                format!("{s} \u{b7} draft")
            } else {
                s
            }
        });
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(into.map(small));
        if pr.state != PrState::Open {
            return body.into_any_element();
        }
        let checks = d.map_or(&[][..], |d| &d.checks);
        let of = |state| checks.iter().filter(move |c| c.state == state);
        let passed = of(CheckState::Passed).count();
        let folded = passed > FOLD && !self.pull.passed;
        for state in [CheckState::Failed, CheckState::Running, CheckState::Passed] {
            if state == CheckState::Passed && folded {
                continue;
            }
            let rows = of(state).take(ROWS).enumerate();
            let rows: Vec<_> = rows.map(|(n, c)| self.check_row(n, c, cx)).collect();
            body = body.children(rows);
        }
        if passed > FOLD {
            let says = match folded {
                true => format!("{passed} passed"),
                false => "Show fewer".into(),
            };
            let way = if folded {
                "chevron-right"
            } else {
                "chevron-up"
            };
            let hover = pal.accent;
            body = body.child(
                row(state_mark(CheckState::Passed, &pal), says)
                    .id("passed-checks")
                    .debug_selector(|| "pull-fold".into())
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .child(glyph(way, theme::glyph::SM, pal.muted_fg))
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.pull.passed = !app.pull.passed;
                        cx.notify();
                    })),
            );
        }
        let skipped = of(CheckState::Skipped).count();
        if skipped > 0 {
            let mark = state_mark(CheckState::Skipped, &pal);
            body = body.child(row(mark, format!("{skipped} skipped")).text_color(pal.muted_fg));
        }
        if let Some(why) = d.and_then(|d| d.missing.clone()) {
            body = body.child(
                div()
                    .debug_selector(|| "pull-missing".into())
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .py(px(4.))
                    .child(small(why).flex_1().min_w_0())
                    .child(
                        Button::new("pull-settings")
                            .link()
                            .small()
                            .label("Git settings")
                            .on_click(
                                cx.listener(|app, _, _, cx| app.open_settings(Page::Git, cx)),
                            ),
                    ),
            );
        }
        let ahead = self.git.get(&t.id).map_or(0, |g| g.ahead);
        if ahead > 0 {
            let id = t.id.clone();
            let s = if ahead == 1 { "" } else { "s" };
            let up = glyph("arrow-up", theme::glyph::MD, pal.muted_fg).into_any_element();
            body = body.child(
                div()
                    .debug_selector(|| "pull-push".into())
                    .mt(px(6.))
                    .mx(px(-12.))
                    .px_3()
                    .pt(px(6.))
                    .border_t_1()
                    .border_color(pal.border)
                    .child(
                        row(up, format!("{ahead} commit{s} not pushed")).child(
                            Button::new("pull-push")
                                .link()
                                .small()
                                .label("Push")
                                .on_click(cx.listener(move |app, _, window, cx| {
                                    app.push(id.clone(), window, cx)
                                })),
                        ),
                    ),
            );
        }
        let failed = pr.checks.map_or(0, |c| c.failed);
        body.when(failed > 0, |b| {
            let fix = self.fix_button(0, &t.id, failed, cx);
            let name = || "pull-fix".into();
            b.child(div().debug_selector(name).flex().pt(px(8.)).child(fix))
        })
        .into_any_element()
    }

    fn check_row(&self, n: usize, c: &CheckRun, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let failed = c.state == CheckState::Failed;
        let link = failed && (c.log.is_some() || c.url.is_some());
        row(state_mark(c.state, &pal), c.name.clone())
            .when(failed, |d| d.bg(pal.error_fg.opacity(0.1)))
            .when(link, |d| {
                let open = c.clone();
                d.child(
                    Button::new(("check-log", n))
                        .link()
                        .small()
                        .label(if c.log.is_some() { "Log" } else { "Open" })
                        .on_click(
                            cx.listener(move |app, _, window, cx| {
                                app.open_check(&open, window, cx)
                            }),
                        ),
                )
            })
            .children(took(c, now_ms()).map(|took| {
                div()
                    .flex_none()
                    .text_size(px(text::SM))
                    .text_color(pal.muted_fg)
                    .child(took)
            }))
            .into_any_element()
    }

    /// The pull request in a sub-thread's card, in its parent's chat.
    pub(crate) fn render_pull_line(
        &self,
        t: &Thread,
        key: u64,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let pr = t.pr.as_ref()?;
        let pal = palette(cx);
        let (name, tone) = crate::git::pr_badge(pr.state);
        let colour = tone.color(&pal);
        let counts = pr.checks.filter(|_| pr.state == PrState::Open);
        let failed = counts.map_or(0, |c| c.failed);
        let mark = counts.map(|c| match (c.failed, c.running) {
            (0, 0) => CheckState::Passed,
            (0, _) => CheckState::Running,
            _ => CheckState::Failed,
        });
        let line = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .min_h(px(40.))
            .px_3()
            .border_t_1()
            .border_color(pal.border)
            .text_size(px(text::SM))
            .child(glyph(name, theme::glyph::MD, colour))
            .children(
                pr.number
                    .map(|n| div().font_weight(FontWeight::MEDIUM).child(format!("#{n}"))),
            )
            .children(mark.map(|m| state_mark(m, &pal)))
            .children(says(pr).map(|says| {
                let colour = if failed > 0 {
                    pal.error_fg
                } else {
                    pal.muted_fg
                };
                div().text_color(colour).child(says)
            }))
            .child(div().flex_1())
            .when(failed > 0, |d| {
                d.child(self.fix_button(key, &t.id, failed, cx))
            });
        Some(line.into_any_element())
    }

    /// The Log tab: whose log it is, and its end.
    pub(crate) fn render_log_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(log) = &self.pull.log else {
            return div().into_any_element();
        };
        let pal = palette(cx);
        let (text, url) = (log.text.clone(), log.url.clone());
        let bar = crate::panel::toolbar(&pal)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(text::MD))
                    .font_weight(FontWeight::MEDIUM)
                    .child(log.name.clone()),
            )
            .child(
                Button::new("log-copy")
                    .ghost()
                    .small()
                    .icon(icon("copy"))
                    .tooltip("Copy")
                    .on_click(move |_, _, cx| {
                        let all = text.read(cx).value().to_string();
                        cx.write_to_clipboard(ClipboardItem::new_string(all))
                    }),
            )
            .children(url.map(|url| {
                Button::new("log-web")
                    .ghost()
                    .small()
                    .icon(icon("external-link"))
                    .tooltip("Open on the web")
                    .on_click(move |_, _, cx| {
                        open_web(&url, cx);
                    })
            }));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(bar)
            .child(
                // The field fills only a height that is known.
                div().relative().flex_1().min_h_0().child(
                    div()
                        .absolute()
                        .inset_0()
                        .p_3()
                        .font_family(theme::mono())
                        .child(Textarea::new(&log.text).readonly(true).h_full()),
                ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{FileAt, UnsentFile};
    use gpui_kit::{TestAppContext, px, size};

    use super::{
        CheckCounts, CheckRun, CheckState, LOOK, PrInfo, PrState, PullRequestDetails, Request,
        Response, badge, says,
    };
    use crate::drawn::{self, working};

    fn check(name: &str, state: CheckState) -> CheckRun {
        CheckRun {
            log: Some("1".into()),
            name: name.into(),
            state,
            started_at: Some(1_000),
            finished_at: Some(66_000),
            url: None,
        }
    }

    fn details(states: &[CheckState]) -> PullRequestDetails {
        PullRequestDetails {
            url: "https://host/pull/42".into(),
            number: Some(42),
            state: PrState::Open,
            draft: false,
            title: "Add a setting".into(),
            base: "main".into(),
            head: "3f9c21a".into(),
            checks: states.iter().map(|s| check("test", *s)).collect(),
            missing: None,
        }
    }

    fn info(d: &PullRequestDetails) -> PrInfo {
        PrInfo {
            url: d.url.clone(),
            number: d.number,
            state: d.state,
            checks: d.counts(),
        }
    }

    #[core::prelude::v1::test]
    fn a_pull_request_in_a_few_words() {
        use CheckState::{Failed, Passed, Running, Skipped};
        let of = |states: &[CheckState]| says(&info(&details(states)));
        assert_eq!(of(&[]), None);
        assert_eq!(of(&[Skipped]), None);
        assert_eq!(of(&[Passed]).as_deref(), Some("1 check"));
        let runs = of(&[Running, Passed]);
        assert_eq!(runs.as_deref(), Some("1 of 2 checks running"));
        let fails = of(&[Failed, Running, Passed, Passed]);
        assert_eq!(fails.as_deref(), Some("1 of 4 checks failed"));
    }

    /// Each state shows what can be done in it, and nothing else.
    #[gpui_kit::test]
    fn the_card_offers_what_its_state_allows(cx: &mut TestAppContext) {
        use CheckState::{Failed, Passed, Running};
        let (app, cx) = drawn::app(cx);
        cx.simulate_resize(size(px(1400.), px(1400.)));
        let merged = PullRequestDetails {
            state: PrState::Merged,
            ..details(&[Failed])
        };
        let signed_out = PullRequestDetails {
            missing: Some("Sign in to host to see its checks".into()),
            ..details(&[])
        };
        let all = ["pull-fix", "pull-push", "pull-missing", "pull-fold"];
        for (d, ahead, shown) in [
            (details(&[Passed, Running]), 0, vec![]),
            (details(&[Failed, Passed]), 1, vec!["pull-fix", "pull-push"]),
            (details(&[Passed; 6]), 0, vec!["pull-fold"]),
            (signed_out, 0, vec!["pull-missing"]),
            (merged, 1, vec![]),
        ] {
            app.update(cx, |app, cx| {
                let mut t = working(1);
                t.pr = Some(info(&d));
                app.selected = Some(t.id.clone());
                app.settings.details_open = true;
                let status = bunshn_protocol::GitStatus {
                    branch: None,
                    upstream: None,
                    ahead,
                    behind: 0,
                    dirty_files: Vec::new(),
                    is_worktree: false,
                    remote_url: None,
                    default_branch: None,
                };
                app.git.insert(t.id.clone(), status);
                app.threads = vec![t];
                app.pull.details = Some(d);
                cx.notify();
            });
            let frames = cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                window.simulate_next_frame(cx)
            });
            assert_eq!(frames, 0, "something asks for frame after frame");
            assert!(cx.debug_bounds("pull").is_some(), "no card");
            let there: Vec<_> = (all.into_iter())
                .filter(|name| cx.debug_bounds(name).is_some())
                .collect();
            assert_eq!(there, shown);
        }
    }

    /// Looked at again while checks run and the thread is open, and then no more.
    #[gpui_kit::test]
    fn running_checks_are_looked_at_until_they_end(cx: &mut TestAppContext) {
        let (app, cx) = drawn::app(cx);
        let (net, sent) = async_channel::unbounded::<crate::net::Cmd>();
        let runs = details(&[CheckState::Running]);
        app.update(cx, |app, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.envs[0].cmds = net;
            app.envs[0].status = crate::net::Status::Connected;
            app.put_project(env, drawn::project("p", "t1"));
            let mut t = working(1);
            t.pr = Some(info(&runs));
            app.selected = Some(t.id.clone());
            app.threads = vec![t];
            app.pull_sync(cx);
            app.pull_sync(cx);
        });
        let ask = sent.try_recv().expect("asked");
        assert!(matches!(ask.req, Request::GetPullRequest { .. }));
        assert!(sent.try_recv().is_err(), "asked once");
        let answer = |d: &PullRequestDetails| Ok(Response::PullRequestDetails(d.clone()));
        ask.reply.try_send(answer(&runs)).unwrap();
        cx.run_until_parked();
        assert!(sent.try_recv().is_err(), "not at once");
        cx.executor().advance_clock(LOOK);
        cx.run_until_parked();
        let ask = sent.try_recv().expect("asked again");
        ask.reply
            .try_send(answer(&details(&[CheckState::Passed])))
            .unwrap();
        cx.run_until_parked();
        cx.executor().advance_clock(LOOK * 20);
        cx.run_until_parked();
        assert!(sent.try_recv().is_err(), "nothing runs any more");
    }

    #[gpui_kit::test]
    fn the_message_goes_under_what_was_typed_and_is_not_sent(cx: &mut TestAppContext) {
        let (app, cx) = drawn::app(cx);
        let (net, sent) = async_channel::unbounded::<crate::net::Cmd>();
        let (parent, kid) = (working(1).id, working(2).id);
        let to = bunshn_protocol::MessageTo::Thread(kid.clone());
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.envs[0].cmds = net;
            app.put_project(env, drawn::project("p", "t1"));
            app.threads = vec![working(1), working(2)];
            app.threads[1].parent_id = Some(parent.clone());
            app.select(parent, window, cx);
            app.add_typed(&to, "Typed before", &[], window, cx);
            while sent.try_recv().is_ok() {}
            app.fix_checks(kid.clone(), window, cx);
            app.fix_checks(kid.clone(), window, cx);
        });
        let ask = sent.try_recv().expect("asked");
        assert!(matches!(ask.req, Request::PrepareCheckFix { .. }));
        assert!(sent.try_recv().is_err(), "asked once");
        let file = UnsentFile {
            at: FileAt::Upload("u".into()),
            name: "test.log".into(),
            size: 9,
        };
        let fix = Response::CheckFix {
            text: "The check fails.".into(),
            files: vec![file.clone()],
        };
        ask.reply.try_send(Ok(fix)).unwrap();
        cx.run_until_parked();
        app.update(cx, |app, cx| {
            assert_eq!(app.selected.as_ref(), Some(&kid), "its thread is open");
            let box_text = app.input.read(cx).value().to_string();
            assert_eq!(box_text, "Typed before\nThe check fails.");
            assert_eq!(app.typed(&to, cx).files, [file]);
        });
        while let Ok(cmd) = sent.try_recv() {
            assert!(
                !matches!(
                    cmd.req,
                    Request::SendPrompt { .. } | Request::SendWithFiles { .. }
                ),
                "sent by itself"
            );
        }
    }

    #[gpui_kit::test]
    fn only_an_open_one_turns_red(cx: &mut TestAppContext) {
        let (app, cx) = drawn::app(cx);
        app.update(cx, |_, cx| {
            let pal = crate::theme::palette(cx);
            let mut pr = info(&details(&[CheckState::Failed]));
            assert_eq!(badge(&pr, &pal).1, pal.error_fg);
            pr.state = PrState::Closed;
            assert_eq!(badge(&pr, &pal).1, pal.muted_fg);
            pr.state = PrState::Open;
            pr.checks = Some(CheckCounts::default());
            assert_eq!(badge(&pr, &pal).1, pal.success_fg);
        });
    }
}
