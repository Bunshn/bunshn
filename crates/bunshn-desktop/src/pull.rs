//! The open thread's pull request: its card in the Session tab with the checks, the tab with the
//! end of a check's log, the line in a sub-thread's card, the message about failing checks, and
//! merging it.

use std::{collections::HashMap, time::Duration};

use bunshn_client::words::fmt_secs;
use bunshn_protocol::{
    CheckCounts, CheckRun, CheckState, MergeHow, MergeMethod, MergeState, MessageTo, PrInfo,
    PrState, PullRequestDetails, Request, Response, Thread, ThreadId, Workspace,
};
use gpui_kit::component::{
    Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _, DropdownButton},
    input::{Textarea, TextareaState},
    menu::{PopupMenu, PopupMenuItem},
    notification::Notification,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::branchmenu::Act;
use crate::cards::glyph;
use crate::linked_image::open_web;
use crate::settings::PanelTab;
use crate::shell::ellipsize_middle;
use crate::sidebar::{icon, spinner};
use crate::theme::{self, Palette, palette, text};
use crate::timeline::now_ms;

/// How often checks that run are looked at, while their thread is open.
const LOOK: Duration = Duration::from_secs(30);
/// The same when none runs: a review or a merge elsewhere shows at the next look.
const SLOW_LOOK: Duration = Duration::from_secs(300);
/// How long the second press that merges is waited for.
const SURE: Duration = Duration::from_secs(5);
/// Sub-threads whose pull requests are looked at for their cards.
const KIDS: usize = 20;
/// Passed checks are one row from more than this on.
const FOLD: usize = 5;
/// The most rows of one kind.
const ROWS: usize = 50;

#[derive(Default)]
pub(crate) struct Pull {
    /// The pull requests of the open thread and of the sub-threads in its chat.
    of: HashMap<ThreadId, Seen>,
    looks: u64,
    /// The passed checks are unfolded.
    passed: bool,
    pub log: Option<Log>,
    /// Pressed once: whose, at which commit, what was shown, and which press it was.
    sure: Option<(ThreadId, String, MergeHow, u64)>,
    presses: u64,
    /// One is being merged, or changed otherwise.
    busy: Option<ThreadId>,
    how: How,
}

/// What the host said of a pull request.
#[derive(Default)]
struct Seen {
    details: Option<PullRequestDetails>,
    /// Being asked, with the number of the look it is; an answer to another one is late.
    asking: Option<u64>,
    /// The number of the latest look.
    look: u64,
    /// A push starts checks a moment later: look once more.
    again: bool,
}

/// How to merge, as last picked.
#[derive(Default, Clone, Copy)]
struct How {
    method: Option<MergeMethod>,
    keep_branch: bool,
    keep_worktree: bool,
}

impl How {
    /// For `t`, among the ways its repository allows.
    fn of(self, d: &PullRequestDetails, t: &Thread) -> Option<MergeHow> {
        let m = d.merge.as_ref()?;
        let picked = self.method.filter(|p| m.methods.contains(p));
        Some(MergeHow {
            method: picked.or(m.methods.first().copied())?,
            base: d.base.clone(),
            delete_branch: (!self.keep_branch && m.keeps.is_none()).then(|| m.branch.clone()),
            remove_worktree: !self.keep_worktree && own_worktree(t),
        })
    }
}

impl Pull {
    /// Another thread is open: nothing of the last one stays, but how the user likes to merge.
    pub fn leave(&mut self) {
        *self = Pull {
            looks: self.looks,
            presses: self.presses,
            busy: self.busy.take(),
            how: self.how,
            ..Pull::default()
        };
    }

    fn details(&self, id: &ThreadId) -> Option<&PullRequestDetails> {
        self.of.get(id)?.details.as_ref()
    }
}

/// What the press that merges says of the branch that goes with it.
fn deletes(how: &MergeHow) -> String {
    let branch = how.delete_branch.as_ref();
    branch.map_or(String::new(), |b| format!(" and delete {b}"))
}

/// What the second press says it does, in a tool panel of `width`: long names lose their middle, the
/// tooltip has all of it.
fn asks(number: Option<u64>, how: &MergeHow, width: f32) -> String {
    let number = number.map_or(String::new(), |n| format!(" #{n}"));
    let says = |how: &MergeHow| format!("Merge{number} into {}{}?", how.base, deletes(how));
    let whole = says(how);
    // What is left beside the edges, the icon and the menu, at the width of a letter.
    let most = ((width - 100.) / 6.2) as usize;
    let mut over = whole.chars().count().saturating_sub(most);
    let mut how = how.clone();
    for name in how.delete_branch.iter_mut().chain([&mut how.base]) {
        let long = name.chars().count();
        *name = ellipsize_middle(name, long.saturating_sub(over).max(12));
        over = over.saturating_sub(long - name.chars().count());
    }
    says(&how)
}

/// What goes with the worktree that git ignores.
fn takes(how: &MergeHow, m: &MergeState) -> Option<String> {
    const MOST: usize = 8;
    if !how.remove_worktree || m.removes.is_empty() {
        return None;
    }
    let names = m.removes[..m.removes.len().min(MOST)].join(", ");
    Some(match m.removes.len().saturating_sub(MOST) {
        0 => format!("Then removes the worktree with {names}"),
        n => format!("Then removes the worktree with {names} and {n} more folders"),
    })
}

/// The one thing to do next with a pull request.
#[derive(Debug, PartialEq, Eq)]
enum Offer {
    /// Its checks, its commits or a rule come first.
    Nothing,
    Update,
    Ready,
    Merge,
    WhenReady,
    /// The host merges it by itself.
    Waiting,
}

fn offer(d: &PullRequestDetails, ahead: u32) -> Offer {
    let Some(m) = d.merge.as_ref().filter(|_| d.state == PrState::Open) else {
        return Offer::Nothing;
    };
    let c = d.counts().unwrap_or_default();
    match () {
        _ if m.auto == Some(true) => Offer::Waiting,
        // The host does not have them yet.
        _ if ahead > 0 => Offer::Nothing,
        _ if m.update => Offer::Update,
        _ if c.failed > 0 => Offer::Nothing,
        _ if d.draft => Offer::Ready,
        _ if c.running > 0 && m.auto.is_some() => Offer::WhenReady,
        _ if c.running > 0 || m.blocked.is_some() || m.methods.is_empty() => Offer::Nothing,
        _ => Offer::Merge,
    }
}

fn own_worktree(t: &Thread) -> bool {
    matches!(t.workspace, Workspace::Worktree { .. })
}

fn method_label(m: MergeMethod) -> &'static str {
    match m {
        MergeMethod::Squash => "Squash and merge",
        MergeMethod::Merge => "Merge commit",
        MergeMethod::Rebase => "Rebase and merge",
    }
}

fn runs(d: Option<&PullRequestDetails>) -> bool {
    d.and_then(PullRequestDetails::counts)
        .is_some_and(|c| c.running > 0)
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
    /// Look at the pull requests on show, unless what is known of one is what its thread says.
    pub(crate) fn pull_sync(&mut self, cx: &mut Context<Self>) {
        let kids = self.kid_threads().into_iter().rev();
        let kids = kids
            .filter(|t| t.pr.as_ref().is_some_and(|p| p.state == PrState::Open))
            .take(KIDS);
        let shown: Vec<(ThreadId, PrInfo)> = (self.selected_thread().into_iter())
            .chain(kids)
            .filter_map(|t| Some((t.id.clone(), t.pr.clone()?)))
            .collect();
        (self.pull.of).retain(|id, _| shown.iter().any(|(s, _)| s == id));
        for (id, pr) in shown {
            let same = |d: &PullRequestDetails| {
                (&d.url, d.state, d.counts()) == (&pr.url, pr.state, pr.checks)
            };
            let seen = self.pull.of.entry(id.clone()).or_default();
            if seen.asking.is_none() && !seen.details.as_ref().is_some_and(same) {
                self.pull_look(id, cx);
            }
        }
    }

    /// A sign-in changed: it may show now what could not be seen.
    pub(crate) fn pull_signed_in(&mut self, cx: &mut Context<Self>) {
        let hidden = |s: &Seen| s.details.as_ref().is_some_and(|d| d.missing.is_some());
        let ids: Vec<_> = (self.pull.of.iter())
            .filter(|(_, s)| hidden(s))
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.pull_look(id, cx);
        }
    }

    /// Commits went out: the checks begin again.
    pub(crate) fn pull_pushed(&mut self, cx: &mut Context<Self>) {
        self.fetch_git(cx);
        let id = self.selected_thread().filter(|t| t.pr.is_some());
        if let Some(id) = id.map(|t| t.id.clone()) {
            self.pull.of.entry(id.clone()).or_default().again = true;
            self.pull_look(id, cx);
        }
    }

    fn pull_look(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        if !self.connected() {
            return;
        }
        self.pull.looks += 1;
        let look = self.pull.looks;
        let seen = self.pull.of.entry(id.clone()).or_default();
        (seen.asking, seen.look) = (Some(look), look);
        let req = Request::GetPullRequest {
            thread_id: id.clone(),
        };
        self.request(req, cx, move |app, reply, cx| {
            let Some(seen) = app.pull.of.get_mut(&id) else {
                return;
            };
            if seen.asking != Some(look) {
                return;
            }
            seen.asking = None;
            // Not reached: what was known stays, and the next look may do better.
            match reply {
                Some(Ok(Response::PullRequestDetails(d))) => app.pull_seen(id, d, cx),
                _ => app.pull_later(id, SLOW_LOOK, cx),
            }
        });
    }

    fn pull_seen(&mut self, id: ThreadId, d: PullRequestDetails, cx: &mut Context<Self>) {
        let Some(seen) = self.pull.of.get_mut(&id) else {
            return;
        };
        // The host needs a moment after the last check to say that it can be merged.
        let ran = runs(seen.details.as_ref());
        let soon = runs(Some(&d)) || ran || std::mem::take(&mut seen.again);
        let open = d.state == PrState::Open;
        if seen.details.as_ref() != Some(&d) {
            seen.details = Some(d);
            cx.notify();
        }
        if open {
            self.pull_later(id, if soon { LOOK } else { SLOW_LOOK }, cx);
        }
    }

    fn pull_later(&self, id: ThreadId, after: Duration, cx: &mut Context<Self>) {
        let Some(look) = self.pull.of.get(&id).map(|s| s.look) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(after).await;
            this.update(cx, |app, cx| {
                if app.pull.of.get(&id).is_some_and(|s| s.look == look) {
                    app.pull_look(id, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Have the host change the pull request of `id`, then show what it is now.
    fn pull_change(
        &mut self,
        id: ThreadId,
        req: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pull.busy.is_some() {
            return;
        }
        self.pull.busy = Some(id.clone());
        self.pull.sure = None;
        cx.notify();
        let merging = matches!(req, Request::MergePullRequest { .. });
        self.request_in(req, window, cx, move |app, reply, window, cx| {
            app.pull.busy = None;
            cx.notify();
            match reply {
                Some(Ok(Response::PullRequestDetails(d))) => {
                    if merging && d.state == PrState::Open {
                        let note = Notification::info("The host is still merging it");
                        window.push_notification(note, cx);
                    }
                    if let Some(seen) = app.pull.of.get_mut(&id) {
                        // A look from before this shows what was.
                        (seen.asking, seen.again) = (None, true);
                    }
                    app.pull_seen(id, d, cx);
                    // Its worktree may be gone.
                    app.fetch_git(cx);
                }
                other => {
                    if let Some(Err(e)) = other {
                        window.push_notification(Notification::error(e), cx);
                    }
                    if app.pull.of.contains_key(&id) {
                        app.pull_look(id, cx);
                    }
                }
            }
        });
    }

    /// The first press asks, the second one merges, if it still shows what it did at the first.
    fn press_merge(
        &mut self,
        id: ThreadId,
        head: String,
        how: MergeHow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sure = self.pull.sure.as_ref();
        if sure.is_some_and(|(of, at, was, _)| (of, at, was) == (&id, &head, &how)) {
            let thread_id = id.clone();
            let req = Request::MergePullRequest {
                thread_id,
                head,
                how,
            };
            return self.pull_change(id, req, window, cx);
        }
        self.pull.presses += 1;
        let press = self.pull.presses;
        self.pull.sure = Some((id, head, how, press));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SURE).await;
            this.update(cx, |app, cx| {
                if app.pull.sure.as_ref().is_some_and(|s| s.3 == press) {
                    app.pull.sure = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// What a merge takes along, to read before the press.
    fn pull_takes(&self, t: &Thread, d: &PullRequestDetails) -> Option<Stateful<Div>> {
        let ahead = self.git.get(&t.id).map_or(0, |g| g.ahead);
        if !matches!(offer(d, ahead), Offer::Merge | Offer::WhenReady) {
            return None;
        }
        let says = takes(&self.pull.how.of(d, t)?, d.merge.as_ref()?)?;
        let line = div().id("pull-takes").text_size(px(text::SM)).child(says);
        Some(line.debug_selector(|| "pull-takes".into()))
    }

    /// The button for what comes next with the pull request of `t`, in a panel of `width` px.
    fn pull_button(
        &self,
        key: u64,
        t: &Thread,
        d: &PullRequestDetails,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let ahead = self.git.get(&t.id).map_or(0, |g| g.ahead);
        let m = d.merge.as_ref()?;
        let busy = self.pull.busy.is_some();
        let mine = self.pull.busy.as_ref() == Some(&t.id);
        let (id, head) = (t.id.clone(), d.head.clone());
        let button = |name: &'static str| {
            Button::new((name, key as usize))
                .primary()
                .small()
                .disabled(busy)
        };
        let named = |name: &'static str, e: AnyElement| {
            let e = div()
                .flex_none()
                .debug_selector(move || name.into())
                .child(e);
            Some(e.into_any_element())
        };
        match offer(d, ahead) {
            Offer::Nothing => None,
            Offer::Update => {
                let act = cx.listener(move |app, _, window, cx| {
                    cx.stop_propagation();
                    if app.selected.as_ref() != Some(&id) {
                        app.open_thread(id.clone(), window, cx);
                    }
                    app.press_sync(id.clone(), Act::Update, window, cx);
                });
                let b = button("pull-update")
                    .icon(icon("git-merge"))
                    .label(format!("Update from {}", d.base))
                    .on_click(act);
                named("pull-update", b.into_any_element())
            }
            Offer::Ready => {
                let act = cx.listener(move |app, _, window, cx| {
                    cx.stop_propagation();
                    let thread_id = id.clone();
                    let req = Request::MarkPullRequestReady { thread_id };
                    app.pull_change(id.clone(), req, window, cx);
                });
                let b = button("pull-ready").label("Mark as ready").on_click(act);
                named("pull-ready", b.into_any_element())
            }
            Offer::Waiting => {
                let act = cx.listener(move |app, _, window, cx| {
                    cx.stop_propagation();
                    let req = Request::SetAutoMerge {
                        thread_id: id.clone(),
                        head: head.clone(),
                        how: None,
                    };
                    app.pull_change(id.clone(), req, window, cx);
                });
                let cancel = Button::new(("pull-cancel", key as usize))
                    .link()
                    .small()
                    .label("Cancel")
                    .disabled(busy)
                    .on_click(act);
                let row = div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child("Merges when ready")
                    .child(cancel);
                named("pull-waiting", row.into_any_element())
            }
            Offer::WhenReady => {
                let how = self.pull.how.of(d, t)?;
                let asked = how.clone();
                let act = cx.listener(move |app, _, window, cx| {
                    cx.stop_propagation();
                    let req = Request::SetAutoMerge {
                        thread_id: id.clone(),
                        head: head.clone(),
                        how: Some(asked.clone()),
                    };
                    app.pull_change(id.clone(), req, window, cx);
                });
                let b = button("pull-auto")
                    .icon(icon("git-merge"))
                    .label("Merge when ready")
                    .tooltip(format!("{}{}", method_label(how.method), deletes(&how)))
                    .on_click(act);
                named("pull-auto", self.with_ways(key, b, m, how, t, cx))
            }
            Offer::Merge => {
                let how = self.pull.how.of(d, t)?;
                let asked = how.clone();
                let sure = self.pull.sure.as_ref();
                let sure = sure.is_some_and(|(of, at, was, _)| (of, at, was) == (&id, &head, &how));
                let label = match (mine, sure) {
                    (true, _) => "Merging\u{2026}".into(),
                    (_, true) => asks(d.number, &how, width),
                    _ => "Merge".to_owned(),
                };
                let act = cx.listener(move |app, _, window, cx| {
                    cx.stop_propagation();
                    app.press_merge(id.clone(), head.clone(), asked.clone(), window, cx);
                });
                let b = button("pull-merge")
                    .icon(icon("git-merge"))
                    .label(label)
                    .tooltip(format!("{}{}", method_label(how.method), deletes(&how)))
                    .on_click(act);
                named("pull-merge", self.with_ways(key, b, m, how, t, cx))
            }
        }
    }

    /// `button` with the menu of how to merge, and what to do after that.
    fn with_ways(
        &self,
        key: u64,
        button: Button,
        m: &MergeState,
        how: MergeHow,
        t: &Thread,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (m, own, app) = (m.clone(), own_worktree(t), cx.entity());
        let ways = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            let set = |item: PopupMenuItem, change: fn(&mut How, Option<MergeMethod>), to| {
                let app = app.clone();
                item.on_click(move |_, _, cx| {
                    app.update(cx, |a, cx| {
                        change(&mut a.pull.how, to);
                        // It asks again for what is picked now.
                        a.pull.sure = None;
                        cx.notify();
                    });
                })
            };
            let menu = m.methods.iter().fold(menu, |menu, &way| {
                let hint = match (way, m.commits) {
                    (MergeMethod::Squash, _) => Some("one commit".to_owned()),
                    (MergeMethod::Merge, Some(n)) if n > 1 => Some(format!("keeps all {n}")),
                    _ => None,
                };
                let item = PopupMenuItem::element(move |_, cx| {
                    let pal = palette(cx);
                    div()
                        .flex()
                        .w_full()
                        .gap(px(24.))
                        .child(div().flex_1().child(method_label(way)))
                        .children(hint.clone().map(|h| {
                            div()
                                .text_size(px(text::SM))
                                .text_color(pal.muted_fg)
                                .child(h)
                        }))
                })
                .accessibility_label(method_label(way))
                .checked(way == how.method);
                menu.item(set(item, |how, to| how.method = to, Some(way)))
            });
            let branch = match m.keeps.clone() {
                None => PopupMenuItem::new("Then delete the branch"),
                Some(why) => PopupMenuItem::element(move |_, _| {
                    div()
                        .flex()
                        .w_full()
                        .gap(px(24.))
                        .child(div().flex_1().child("Then delete the branch"))
                        .child(div().text_size(px(text::SM)).child(why.clone()))
                })
                .accessibility_label("Then delete the branch")
                .disabled(true),
            };
            let branch = branch.checked(how.delete_branch.is_some());
            let menu = menu.separator().item(set(
                branch,
                |how, _| how.keep_branch = !how.keep_branch,
                None,
            ));
            if !own {
                return menu;
            }
            let tree = PopupMenuItem::new("Then remove the worktree").checked(how.remove_worktree);
            menu.item(set(
                tree,
                |how, _| how.keep_worktree = !how.keep_worktree,
                None,
            ))
        };
        DropdownButton::new(("pull-ways", key as usize))
            .button(button)
            .primary()
            .small()
            .disabled(self.pull.busy.is_some())
            .menu_accessibility_label("How to merge")
            .dropdown_menu(ways)
            .into_any_element()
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
        // Its tab is always docked.
        if !self.in_main_window(window) {
            let c = c.clone();
            return self.show_in_main(window, cx, move |app, window, cx| {
                app.open_check(&c, window, cx)
            });
        }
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
                    app.show_tab(PanelTab::Log, window, cx);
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
        if !self.in_main_window(window) {
            return self.show_in_main(window, cx, move |app, window, cx| {
                app.fix_checks(id, window, cx)
            });
        }
        self.fixing = Some(id.clone());
        if self.selected.as_ref() != Some(&id) {
            self.open_thread(id.clone(), window, cx);
        }
        self.input.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
        let req = Request::PrepareCheckFix {
            thread_id: id.clone(),
        };
        self.request_in(req, window, cx, move |app, reply, window, cx| {
            app.fixing = None;
            match reply {
                Some(Ok(Response::CheckFix { text, files })) => {
                    app.add_typed(&MessageTo::Thread(id), &text, &files, window, cx);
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
    pub(crate) fn render_pull(
        &self,
        t: &Thread,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let pr = t.pr.as_ref()?;
        let pal = palette(cx);
        let d = self.pull.details(&t.id).filter(|d| d.url == pr.url);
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
        let body = self.render_pull_body(t, pr, d, width, cx);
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
        width: f32,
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
                            .on_click({
                                let env = self.env_of_project(&t.project_id).cfg.id.clone();
                                cx.listener(move |app, _, window, cx| {
                                    let env = env.clone();
                                    app.show_in_main(window, cx, |app, _, cx| {
                                        app.open_computer(env, cx)
                                    })
                                })
                            }),
                    ),
            );
        }
        let ahead = self.git.get(&t.id).map_or(0, |g| g.ahead);
        let up = glyph("arrow-up", theme::glyph::MD, pal.muted_fg).into_any_element();
        if let Some(p) = self.replacing(t) {
            let branch = t.branch.as_deref().unwrap_or_default();
            let line =
                row(up, crate::rebase::replaces(p, branch)).child(self.push_button(t, p, cx));
            body = body.child(line.debug_selector(|| "pull-force".into()));
        } else if ahead > 0 {
            let id = t.id.clone();
            let s = if ahead == 1 { "" } else { "s" };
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
        let merge = d.and_then(|d| d.merge.as_ref());
        if let Some(why) = merge.and_then(|m| m.blocked.clone()) {
            let mark = glyph("lock", theme::glyph::MD, pal.muted_fg).into_any_element();
            body = body.child(row(mark, why).debug_selector(|| "pull-blocked".into()));
        }
        let failed = pr.checks.map_or(0, |c| c.failed);
        let fix = (failed > 0).then(|| {
            let fix = self.fix_button(0, &t.id, failed, cx);
            div().debug_selector(|| "pull-fix".into()).child(fix)
        });
        let next = d.and_then(|d| self.pull_button(0, t, d, width, cx));
        if fix.is_some() || next.is_some() {
            let bar = div().flex().flex_wrap().gap(px(8.)).pt(px(8.));
            body = body.child(bar.text_size(px(text::MD)).children(fix).children(next));
        }
        if let Some(takes) = d.and_then(|d| self.pull_takes(t, d)) {
            body = body.child(takes.pt(px(6.)).text_color(pal.muted_fg));
        }
        body.into_any_element()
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
        let d = self.pull.details(&t.id).filter(|d| d.url == pr.url);
        let d = d.filter(|_| pr.state == PrState::Open);
        let blocked = d.and_then(|d| d.merge.as_ref()?.blocked.clone());
        let next = d.and_then(|d| self.pull_button(key, t, d, self.panel_w, cx));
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
            .children(blocked.map(|why| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(pal.muted_fg)
                    .child(why)
            }))
            .when(failed > 0, |d| {
                d.child(self.fix_button(key, &t.id, failed, cx))
            })
            .children(next);
        let takes = d.and_then(|d| self.pull_takes(t, d));
        let takes = takes.map(|d| d.px_3().pb(px(8.)).text_color(pal.muted_fg));
        Some(div().child(line).children(takes).into_any_element())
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
        CheckCounts, CheckRun, CheckState, LOOK, MergeHow, MergeMethod, MergeState, Offer, PrInfo,
        PrState, PullRequestDetails, Request, Response, SLOW_LOOK, SURE, Seen, asks, badge,
        deletes, offer, says, takes,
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
            merge: None,
        }
    }

    /// One that its host merges in two ways, if `change` leaves it at that.
    fn mergeable(states: &[CheckState], change: fn(&mut MergeState)) -> PullRequestDetails {
        let mut merge = MergeState {
            methods: vec![MergeMethod::Squash, MergeMethod::Merge],
            commits: Some(3),
            branch: "bunshn/retry".into(),
            ..MergeState::default()
        };
        change(&mut merge);
        PullRequestDetails {
            merge: Some(merge),
            ..details(states)
        }
    }

    fn seen(d: PullRequestDetails) -> Seen {
        Seen {
            details: Some(d),
            ..Seen::default()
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
        let draft = PullRequestDetails {
            draft: true,
            ..mergeable(&[Passed], |_| {})
        };
        let all = [
            "pull-fix",
            "pull-push",
            "pull-missing",
            "pull-fold",
            "pull-blocked",
            "pull-update",
            "pull-ready",
            "pull-merge",
            "pull-auto",
            "pull-waiting",
        ];
        for (d, ahead, shown) in [
            (details(&[Passed, Running]), 0, vec![]),
            (details(&[Failed, Passed]), 1, vec!["pull-fix", "pull-push"]),
            (details(&[Passed; 6]), 0, vec!["pull-fold"]),
            (signed_out, 0, vec!["pull-missing"]),
            (merged, 1, vec![]),
            (mergeable(&[Passed], |_| {}), 0, vec!["pull-merge"]),
            (mergeable(&[Passed], |_| {}), 2, vec!["pull-push"]),
            (mergeable(&[Failed], |_| {}), 0, vec!["pull-fix"]),
            (mergeable(&[Running], |_| {}), 0, vec![]),
            (
                mergeable(&[Running], |m| m.auto = Some(false)),
                0,
                vec!["pull-auto"],
            ),
            (
                mergeable(&[Running], |m| m.auto = Some(true)),
                0,
                vec!["pull-waiting"],
            ),
            (
                mergeable(&[Passed], |m| m.blocked = Some("1 review needed".into())),
                0,
                vec!["pull-blocked"],
            ),
            (
                mergeable(&[Passed], |m| {
                    m.blocked = Some("Conflicts with main".into());
                    m.update = true;
                }),
                0,
                vec!["pull-blocked", "pull-update"],
            ),
            (draft, 0, vec!["pull-ready"]),
        ] {
            app.update(cx, |app, cx| {
                let mut t = working(1);
                t.pr = Some(info(&d));
                app.selected = Some(t.id.clone());
                app.settings.places.show_dock(true);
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
                app.pull.of.insert(t.id.clone(), seen(d));
                app.threads = vec![t];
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
        // Once more, as the host needs a moment to say that it can be merged, then seldom.
        cx.executor().advance_clock(LOOK);
        cx.run_until_parked();
        let ask = sent.try_recv().expect("asked after the last check");
        ask.reply
            .try_send(answer(&details(&[CheckState::Passed])))
            .unwrap();
        cx.run_until_parked();
        cx.executor().advance_clock(SLOW_LOOK - LOOK);
        cx.run_until_parked();
        assert!(sent.try_recv().is_err(), "nothing runs any more");
        cx.executor().advance_clock(LOOK);
        cx.run_until_parked();
        assert!(sent.try_recv().is_ok(), "a review may have come in");
        // Another thread is open: nobody looks at this one.
        app.update(cx, |app, cx| app.leave_thread(None, cx));
        cx.executor().advance_clock(SLOW_LOOK * 3);
        cx.run_until_parked();
        assert!(sent.try_recv().is_err(), "it is not on show");
    }

    /// The first press asks, only a second one soon after it merges, and what was shown then.
    #[gpui_kit::test]
    fn merging_takes_two_presses(cx: &mut TestAppContext) {
        let (app, cx) = drawn::app(cx);
        let (net, sent) = async_channel::unbounded::<crate::net::Cmd>();
        let id = working(1).id;
        let d = mergeable(&[CheckState::Passed], |_| {});
        app.update(cx, |app, _| {
            let env = app.envs[0].cfg.id.clone();
            app.envs[0].cmds = net;
            app.put_project(env, drawn::project("p", "t1"));
            let mut t = working(1);
            t.pr = Some(info(&d));
            app.selected = Some(id.clone());
            let how = app.pull.how.of(&d, &t).unwrap();
            assert_eq!(
                (how.method, how.base.as_str()),
                (MergeMethod::Squash, "main")
            );
            assert!(!how.remove_worktree, "it has none");
            app.threads = vec![t];
            app.pull.of.insert(id.clone(), seen(d.clone()));
        });
        // Only a branch that Bunshn made goes, and the press that merges names it.
        app.update(cx, |app, _| {
            let mut d = d.clone();
            let how = app.pull.how.of(&d, &app.threads[0]).unwrap();
            assert_eq!(deletes(&how), " and delete bunshn/retry");
            assert_eq!(
                asks(Some(42), &how, 440.),
                "Merge #42 into main and delete bunshn/retry?"
            );
            // Long names stay in the card, however narrow, and keep both ends.
            let branch = "bunshn/cover-the-retry-budget-and-its-settings";
            let base = "release/of-the-year-with-a-long-name";
            for (width, base) in [(440., "main"), (360., "main"), (440., base)] {
                let how = MergeHow {
                    base: base.into(),
                    delete_branch: Some(branch.into()),
                    ..how.clone()
                };
                let label = asks(Some(42), &how, width);
                assert!(label.chars().count() as f32 * 6.2 <= width - 80., "{label}");
                assert!(label.contains("delete bun") && label.ends_with("ings?"));
            }
            // So are the folders that go with the worktree.
            let m = d.merge.as_mut().unwrap();
            m.removes = vec!["target/".into(), "web/node_modules/".into()];
            assert_eq!(takes(&how, m), None, "it has no worktree");
            let gone = MergeHow {
                remove_worktree: true,
                ..how
            };
            assert_eq!(
                takes(&gone, m).unwrap(),
                "Then removes the worktree with target/, web/node_modules/"
            );
            m.keeps = Some("not made by Bunshn".into());
            let how = app.pull.how.of(&d, &app.threads[0]).unwrap();
            assert_eq!((deletes(&how), how.delete_branch), (String::new(), None));
        });
        let press_on = |cx: &mut gpui_kit::VisualTestContext, head: &str, base: &str| {
            app.update_in(cx, |app, window, cx| {
                let t = app.threads[0].clone();
                let mut d = d.clone();
                d.base = base.into();
                let how = app.pull.how.of(&d, &t).unwrap();
                app.press_merge(id.clone(), head.into(), how, window, cx);
            });
            sent.try_recv().ok()
        };
        let press = |cx: &mut gpui_kit::VisualTestContext, head| press_on(cx, head, "main");
        assert!(press(cx, "aa").is_none(), "one press is no merge");
        cx.executor().advance_clock(SURE);
        cx.run_until_parked();
        assert!(press(cx, "aa").is_none(), "the first press is long ago");
        assert!(press(cx, "bb").is_none(), "another commit is shown");
        assert!(
            press_on(cx, "bb", "next").is_none(),
            "another base is shown"
        );
        assert!(press(cx, "bb").is_none(), "and again");
        let ask = press(cx, "bb").expect("merged");
        assert!(
            matches!(ask.req, Request::MergePullRequest { head, how, .. } if head == "bb"
                && how.base == "main" && how.delete_branch.as_deref() == Some("bunshn/retry"))
        );
        assert!(
            press(cx, "bb").is_none() && press(cx, "bb").is_none(),
            "one at a time"
        );

        let merged = PullRequestDetails {
            state: PrState::Merged,
            merge: None,
            ..d.clone()
        };
        let done = Ok(Response::PullRequestDetails(merged));
        ask.reply.try_send(done).unwrap();
        cx.run_until_parked();
        app.update(cx, |app, _| {
            let d = app.pull.details(&id).unwrap();
            assert_eq!((d.state, offer(d, 0)), (PrState::Merged, Offer::Nothing));
        });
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
            assert_eq!(app.selected.as_ref(), Some(&kid), "its thread is open");
        });
        let asked = std::iter::from_fn(|| sent.try_recv().ok());
        let mut asked: Vec<_> = asked
            .filter(|c| matches!(c.req, Request::PrepareCheckFix { .. }))
            .collect();
        assert_eq!(asked.len(), 1, "asked once");
        let ask = asked.remove(0);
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

    #[gpui_kit::test]
    fn a_late_answer_takes_no_keyboard(cx: &mut TestAppContext) {
        let mut b = crate::toolwin::tests::Bunshn::new(cx);
        let front = b.late(
            |app, window, cx| app.fix_checks(working(1).id, window, cx),
            |req| {
                matches!(req, Request::PrepareCheckFix { .. }).then(|| Response::CheckFix {
                    text: "The check fails.".into(),
                    files: Vec::new(),
                })
            },
        );
        assert_eq!(front, Some(b.main), "the press shows the message box");
        b.act(|app, _, cx| {
            assert_eq!(app.input.read(cx).value(), "The check fails.");
        });
        let front = b.late(
            |app, window, cx| app.open_check(&check("test", CheckState::Failed), window, cx),
            |req| {
                let end = Response::CheckLog(Some("the end".into()));
                matches!(req, Request::GetCheckLog { .. }).then_some(end)
            },
        );
        assert_eq!(front, Some(b.main));
        b.act(|app, _, _| assert!(app.pull.log.is_some()));
    }
}
