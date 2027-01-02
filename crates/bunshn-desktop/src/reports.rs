//! A sub-thread on a card of its own in the chat above it: what it reported, or what it asks the
//! user. What the card says and where it stands is shared with the phone
//! (`bunshn_client::reports`); how it works on is a row (`workers.rs`).

use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use bunshn_client::reports::{self, Outcome, age, outcome};
use bunshn_client::words::{BEING_WRITTEN, NOT_CONFIRMED, one_line, shown_place, visible};
use bunshn_client::workers::{Kind, State, Worker, is_worker};
use bunshn_protocol::{
    ChildReport, Document, PASSED_ON, PassedOn, Role, ShownPlace, Thread, ThreadId, TurnInfo,
    answers_in,
};
use gpui_kit::component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::cards::glyph;
use crate::sidebar::icon;
use crate::theme::{self, Palette, palette, text};
use crate::timeline::{At, Item, Row, TimelineState, TlRow, clock_time, hash, now_ms};
use crate::workers::state_mark;

/// A report as its card shows it. The whole reply is read from the message when the card opens.
pub(crate) struct Report {
    /// The sub-thread, as `workers::key` names its row.
    pub kid: u64,
    pub id: ThreadId,
    title: String,
    outcome: Outcome,
    /// A file or a page.
    document: Option<ShownPlace>,
    /// The user's answers to what it asked; `None`: declined.
    answers: Vec<(String, Option<String>)>,
    /// There is a reply to open.
    folds: bool,
}

impl Report {
    pub fn read(text: &str) -> Option<Box<Self>> {
        let r = ChildReport::parse(text)?;
        let answers = r.answers.and_then(answers_in).unwrap_or_default();
        Some(Box::new(Self {
            kid: hash(r.id),
            id: ThreadId(r.id.to_owned()),
            title: one_line(r.title),
            outcome: outcome(&r),
            document: r.document.map(|d| match d {
                Document::File(path) => ShownPlace::File {
                    path: path.to_owned(),
                    line: None,
                },
                Document::Page(id) => ShownPlace::Page(id),
            }),
            answers: (answers.into_iter())
                .map(|(q, a)| (q.to_owned(), a.map(str::to_owned)))
                .collect(),
            folds: r.reply.is_some(),
        }))
    }
}

/// What the main agent passed on to a sub-thread as the user's answer: a line in the main chat.
pub(crate) struct Passed {
    title: String,
    /// What it passed on.
    said: String,
    /// The questions that it answered.
    to: String,
}

impl Passed {
    pub fn read(role: Role, message_id: Option<&str>, text: &str) -> Option<Box<Self>> {
        let p = PassedOn::parse(role, message_id, text)?;
        let said = p.text.split_whitespace().collect::<Vec<_>>().join(" ");
        Some(Box::new(Self {
            title: visible(&one_line(p.title)),
            said: visible(&said),
            to: visible(&p.questions.join(" \u{b7} ")),
        }))
    }

    /// `key`: of its message.
    pub fn render(&self, key: u64, pal: &Palette) -> AnyElement {
        // All of it is in the tooltip: it was sent in the user's name.
        div()
            .id(("passed", key as usize))
            .debug_selector(move || format!("passed-{key}"))
            .flex()
            .gap(px(8.))
            .text_size(px(text::SM))
            .text_color(pal.muted_fg)
            .tooltip(crate::panel::tip(format!(
                "{}\n\n{}\n\n{}",
                self.title, self.to, self.said
            )))
            .child(div().flex_none().child("Passed on to"))
            // Apart from the answer, which a title could imitate.
            .child(
                div()
                    .debug_selector(move || format!("passed-title-{key}"))
                    .flex_none()
                    .max_w(px(200.))
                    .truncate()
                    .px(px(6.))
                    .rounded(px(5.))
                    .bg(pal.accent)
                    .child(self.title.clone()),
            )
            .child(
                div()
                    .debug_selector(move || format!("passed-said-{key}"))
                    .min_w_0()
                    .truncate()
                    .text_color(pal.foreground)
                    .child(self.said.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .opacity(0.7)
                    .child(self.to.clone()),
            )
            .into_any_element()
    }
}

/// The latest report of each sub-thread in a chat, by [`Report::kid`]: the key of its message and
/// when it came.
pub(crate) type Latest = HashMap<u64, (u64, i64)>;

pub(crate) fn latest(tl: &TimelineState) -> Latest {
    let all = tl.items.iter().filter_map(|i| match i {
        Item::Msg { key, at, .. } => Some((i.report()?.kid, (*key, *at))),
        _ => None,
    });
    all.collect()
}

/// The file or page that the latest turn of a chat showed last.
fn shown_last(tl: &TimelineState, root: &str) -> Option<ShownPlace> {
    let turn = &tl.items[tl.turn_start(tl.items.len())..];
    turn.iter().rev().find_map(|i| match i {
        Item::Tool(t) if t.ok != Some(false) => shown_place(&t.name, &t.input_json, root, None)
            .filter(|p| matches!(p, ShownPlace::File { .. } | ShownPlace::Page(_))),
        _ => None,
    })
}

/// What stands at the top of a card, whichever kind it is.
struct Top<'a> {
    key: u64,
    title: String,
    /// "Sub-thread · Codex".
    about: String,
    line: &'a str,
    /// Nobody has read it, or it asks.
    new: bool,
    failed: bool,
    /// How long ago, and since when.
    at: i64,
    mark: AnyElement,
}

impl BunshnApp {
    fn kid_of(&self, id: &ThreadId) -> Option<&Thread> {
        self.threads.iter().find(|t| t.id == *id)
    }

    pub(crate) fn work_of(&self, id: &ThreadId) -> Option<&Worker> {
        let mut all = self.work.rows.iter().map(|(_, w)| w);
        all.find(|w| w.thread() == Some(id))
    }

    /// The user has seen what is new in this report, if it is the latest one of its thread.
    pub(crate) fn report_read(&mut self, id: &ThreadId, key: u64) {
        let last = self.tl_laid.reported.get(&hash(&id.0));
        if last.is_none_or(|(k, _)| *k == key) && !self.report_waits(id) {
            self.tell_read(id);
        }
    }

    /// A newer report of this thread waits in the queue: that is the one nobody has read.
    fn report_waits(&self, id: &ThreadId) -> bool {
        let mut all = self.queued.values().flatten();
        all.any(|p| ChildReport::parse(&p.text).is_some_and(|r| r.id == id.0))
    }

    /// No newer report of its thread is in the open chat.
    pub(crate) fn is_latest(&self, r: &Report, at: At) -> bool {
        let last = self.tl_laid.reported.get(&r.kid);
        last.is_some_and(|(key, _)| *key == at.key)
    }

    /// Open or fold a report where it is: what is above it stays in its place.
    pub(crate) fn fold_report(
        &mut self,
        key: u64,
        open: bool,
        panel: Option<ThreadId>,
        cx: &mut Context<Self>,
    ) {
        self.tl.group_open.insert(key, open);
        let (rows, list) = match &panel {
            Some(id) => match self.kids.panes.of(id) {
                Some(p) => (&p.rows, &p.list),
                None => return,
            },
            None => (&self.tl_rows, &self.tl_list),
        };
        let its = |r: &TlRow| matches!(r.row, Row::User(a, _) | Row::Item(a) if a.key == key);
        let ix = rows.iter().position(its);
        list.pause_following_tail();
        // Folded from its end, the card comes back into view.
        let top = list.logical_scroll_top();
        if let Some(item_ix) = ix.filter(|ix| !open && *ix == top.item_ix) {
            list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
        }
        cx.notify();
    }

    fn card_top(&self, top: Top, thread: Option<ThreadId>, cx: &mut Context<Self>) -> Div {
        let pal = palette(cx);
        let (key, at) = (top.key, top.at);
        let color = match (top.failed, top.new) {
            (true, _) => pal.error_fg,
            (_, true) => pal.foreground,
            _ => pal.muted_fg,
        };
        let open = thread.map(|id| {
            let open = Button::new(("card-open", key as usize))
                .icon(icon("maximize-2"))
                .ghost()
                .xsmall()
                .tooltip("Open sub-thread")
                .on_click(cx.listener(move |app, _, window, cx| {
                    cx.stop_propagation();
                    app.open_thread(id.clone(), window, cx)
                }));
            let hidden = div().opacity(0.).group_hover("card", |s| s.opacity(1.));
            hidden.flex_none().child(open)
        });
        let kind = top.about.len();
        let words = match top.line {
            "" => top.about,
            line => format!("{} \u{b7} {line}", top.about),
        };
        let style = HighlightStyle {
            color: Some(pal.muted_fg),
            font_weight: Some(FontWeight::MEDIUM),
            ..HighlightStyle::default()
        };
        div()
            .flex()
            .gap(px(10.))
            .child(div().flex_none().pt(px(3.)).child(glyph(
                Kind::SubThread.icon(),
                theme::glyph::MD,
                color,
            )))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .h(px(20.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(text::MD))
                                    .when(top.new, |d| d.font_weight(FontWeight::BOLD))
                                    .child(visible(&top.title)),
                            )
                            .children(open)
                            .child(
                                div()
                                    .id(("card-age", key as usize))
                                    .flex_none()
                                    .text_size(px(text::SM))
                                    .text_color(pal.muted_fg)
                                    .tooltip(crate::panel::tip(clock_time(
                                        at,
                                        chrono::Local::now(),
                                    )))
                                    .child(age(at, now_ms())),
                            )
                            .child(top.mark),
                    )
                    .child(
                        div()
                            .text_size(px(text::SM))
                            .text_color(color)
                            .line_clamp(3)
                            .child(StyledText::new(words).with_highlights([(0..kind, style)])),
                    ),
            )
    }

    /// The document of a card: its name, where it is, and a click opens it beside the chat.
    pub(crate) fn card_document(
        &self,
        key: u64,
        kid: &ThreadId,
        place: &ShownPlace,
        latest: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let (mark, name, at) = match place {
            ShownPlace::File { path, .. } => {
                let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
                let project = self.kid_of(kid).and_then(|t| self.project(&t.project_id));
                let at = match project {
                    Some(p) => format!("File in {}", p.name),
                    None => "File".to_owned(),
                };
                ("file-text", name.to_owned(), at)
            }
            ShownPlace::Page(id) => {
                let name = self.scratch_title(*id);
                let name = name.unwrap_or_else(|| format!("Page {id}"));
                ("notebook-pen", name, "Scratchpad".to_owned())
            }
            _ => return div().into_any_element(),
        };
        let path = match place {
            ShownPlace::File { path, .. } => Some(self.document_path(kid, path)),
            _ => None,
        };
        let gone = (path.as_ref())
            .is_some_and(|path| self.files.gone.contains(&(kid.clone(), path.clone())));
        let written = self.document_written(kid, place);
        let small = |text: String| {
            div()
                .truncate()
                .text_size(px(text::SM))
                .text_color(pal.muted_fg)
                .child(text)
        };
        let (go, to) = (kid.clone(), place.clone());
        div()
            .id(("card-document", key as usize))
            .debug_selector(move || format!("document-{key}"))
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(8.))
            .border_1()
            .border_color(pal.border)
            .child(glyph(mark, theme::glyph::MD, pal.muted_fg))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(text::MD))
                            .child(visible(&name)),
                    )
                    .child(match written {
                        true => small(BEING_WRITTEN.into()).text_color(pal.primary),
                        false => small(if gone { "No longer there".into() } else { at }),
                    }),
            )
            .cursor_pointer()
            .hover(|s| s.bg(pal.accent.opacity(0.5)))
            .child(glyph("chevron-right", theme::glyph::MD, pal.muted_fg))
            .when_some(path, |d, path| d.tooltip(crate::panel::tip(visible(&path))))
            // Also where it was gone: it may be there again.
            .on_click(cx.listener(move |app, _, window, cx| {
                cx.stop_propagation();
                if latest {
                    app.tell_read(&go);
                }
                app.open_document(&go, to.clone(), window, cx)
            }))
            .into_any_element()
    }

    /// The same as a word on the line of a sub-thread.
    pub(crate) fn document_link(
        &self,
        key: u64,
        t: &Thread,
        place: ShownPlace,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let pal = palette(cx);
        let name = match &place {
            ShownPlace::File { path, .. } => {
                path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned()
            }
            ShownPlace::Page(id) => {
                let name = self.scratch_title(*id);
                name.unwrap_or_else(|| format!("Page {id}"))
            }
            _ => return None,
        };
        let id = t.id.clone();
        Some(
            div()
                .id(("sub-document", key as usize))
                .debug_selector(move || format!("document-{key}"))
                .flex_none()
                .max_w(relative(0.35))
                .truncate()
                .text_color(pal.primary)
                .hover(|s| s.underline())
                .child(visible(&name))
                .on_click(cx.listener(move |app, _, window, cx| {
                    cx.stop_propagation();
                    app.tell_read(&id);
                    app.open_document(&id, place.clone(), window, cx)
                }))
                .into_any_element(),
        )
    }

    /// The card of a report, which came as a prompt. `latest`: no newer one of its thread is in
    /// the chat. `panel`: that chat is the one in the panel of this thread.
    pub(crate) fn render_report(
        &self,
        item: &Item,
        r: &Report,
        latest: bool,
        panel: Option<ThreadId>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Item::Msg {
            text: said,
            prepared,
            at,
            key,
            ..
        } = item
        else {
            return div().into_any_element();
        };
        let (pal, key) = (palette(cx), *key);
        let latest = latest && !self.report_waits(&r.id);
        let kid = self.kid_of(&r.id);
        let work = self.work_of(&r.id);
        let open = r.folds && self.tl.group_open.get(&key) == Some(&true);
        let new = latest && kid.is_some_and(|t| t.unread_at.is_some());
        // Why it failed is known only of the latest turn.
        let failed =
            work.filter(|w| latest && r.outcome.state != State::Done && w.state == State::Failed);
        let line = failed.map_or(&*r.outcome.line, |w| &*w.line);
        let state = failed.map_or(r.outcome.state, |w| w.state);
        let top = Top {
            key,
            title: kid.map_or_else(|| r.title.clone(), |t| one_line(&t.title)),
            about: work.map_or_else(|| Kind::SubThread.word().to_owned(), Worker::about),
            line: if open { "" } else { line },
            new,
            failed: failed.is_some(),
            at: *at,
            mark: state_mark(state, !new, &pal),
        };
        let go = kid.map(|t| t.id.clone());
        let id = r.id.clone();
        let fold_in = panel.clone();
        let head = div()
            .id(("report", key as usize))
            .debug_selector(move || format!("report-{key}"))
            .flex()
            .flex_col()
            .gap(px(8.))
            .px_3()
            .py(px(10.))
            .when(r.folds || go.is_some(), |d| {
                let folds = r.folds;
                d.cursor_pointer()
                    .hover(|s| s.bg(pal.accent.opacity(0.3)))
                    .on_click(cx.listener(move |app, _, window, cx| {
                        if latest {
                            app.tell_read(&id);
                        }
                        match folds {
                            true => app.fold_report(key, !open, fold_in.clone(), cx),
                            false => app.open_kid_panel(id.clone(), window, cx),
                        }
                    }))
            })
            .child(self.card_top(top, go.clone(), cx))
            .children(
                r.outcome
                    .question
                    .as_ref()
                    .filter(|_| !open)
                    .map(|q| div().pl(px(24.)).text_size(px(text::SM)).child(q.clone())),
            )
            .children(r.document.as_ref().map(|place| {
                div()
                    .pl(px(24.))
                    .child(self.card_document(key, &r.id, place, latest, cx))
            }));
        let reply = ChildReport::parse(said).filter(|_| open);
        let body = reply.and_then(|r| r.reply).map(reports::body).map(|body| {
            let workspace = self.image_workspace().map(Rc::<Path>::from);
            let message = prepared.prepare(body, workspace.as_ref(), false);
            let id = format!("report-body-{key}");
            // Its blocks run where it was written.
            let of = kid.map(|t| &t.id);
            let pane = panel.as_ref().and_then(|id| self.kids.panes.of(id));
            let width = pane.map_or(self.chat_w - 24., |p| self.pane_text_w(p));
            let text = message.markdown(body);
            let text = self.rich_text_in(width, id.clone(), text, of, &pal, cx);
            if panel.is_none() {
                self.mark_message(&id, key, message.markdown(body), cx);
            }
            div()
                .border_t_1()
                .border_color(pal.border)
                .px_3()
                .py(px(10.))
                .child(text)
        });
        // Not in the reply, which could imitate it.
        let told = body.as_ref().and_then(|_| told(&r.answers, &pal));
        let worked = work.filter(|_| latest).map(|w| w.worked(now_ms()));
        let worked = worked.filter(|w| !w.is_empty());
        let foot = open.then(|| {
            div()
                .debug_selector(move || format!("report-foot-{key}"))
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(6.))
                .py(px(4.))
                .border_t_1()
                .border_color(pal.border)
                .child(
                    Button::new(("report-fold", key as usize))
                        .ghost()
                        .small()
                        .icon(icon("chevron-up"))
                        .label("Fold")
                        .on_click(cx.listener(move |app, _, _, cx| {
                            app.fold_report(key, false, panel.clone(), cx)
                        })),
                )
                .child(div().flex_1())
                .children(worked.map(|w| {
                    div()
                        .text_size(px(text::SM))
                        .text_color(pal.muted_fg)
                        .child(format!("Worked {w}"))
                }))
                .children(go.map(|id| {
                    Button::new(("report-thread", key as usize))
                        .ghost()
                        .small()
                        .label("Open thread")
                        .text_color(pal.primary)
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.open_thread(id.clone(), window, cx)
                        }))
                }))
        });
        card(pal.border, &pal)
            .child(head)
            .children(body)
            .children(told)
            .children(foot)
            .into_any_element()
    }

    /// A report of a sub-thread whose line in this chat says what came of it. One of a thread that
    /// is gone keeps its card, and so do a turn that was taken back and what a search went to.
    pub(crate) fn on_a_line(&self, at: At, turn: Option<&TurnInfo>) -> bool {
        let Some(report) = self.tl.items.get(at.ix).and_then(Item::report) else {
            return false;
        };
        let kid = self.kid_of(&report.id);
        kid.is_some_and(|t| is_worker(t) && t.parent_id == self.selected)
            && self.tl.shown != Some(at.key)
            && !turn.is_some_and(|t| t.reverted)
    }

    /// The document that a sub-thread of the open chat gave last.
    pub(crate) fn result_document(&self, t: &Thread) -> Option<ShownPlace> {
        let key = hash(&t.id.0);
        let mut reports = self.tl.items.iter().rev().filter_map(Item::report);
        if let Some(r) = reports.find(|r| r.kid == key)
            && r.document.is_some()
        {
            return r.document.clone();
        }
        let tl = self.kids.tl.get(&t.id)?;
        let shown = shown_last(tl, &self.thread_dir(t));
        shown.or_else(|| self.documents(t).into_iter().next())
    }

    /// What the user answered a sub-thread before its last report, in a line. What the agent passed
    /// on for them has its own.
    pub(crate) fn answered_line(&self, t: &Thread) -> Option<String> {
        let key = hash(&t.id.0);
        let mut reports = self.tl.items.iter().rev().filter_map(Item::report);
        let r = reports.find(|r| r.kid == key)?;
        let own = r.answers.iter().filter_map(|(question, answer)| {
            let (answer, passed) = given(answer.as_ref()?);
            (!passed).then(|| format!("{question} {answer}"))
        });
        let own: Vec<String> = own.collect();
        (!own.is_empty()).then(|| format!("You answered: {}", own.join(" \u{b7} ")))
    }

    /// What came of a sub-thread, in a sentence: of its last reply, with the question it ends on.
    pub(crate) fn result_of(&self, t: &Thread) -> Option<String> {
        let tl = self.kids.tl.get(&t.id)?;
        let turn = &tl.items[tl.turn_start(tl.items.len())..];
        let reply = turn.iter().rev().find_map(|i| match i {
            Item::Msg {
                role: Role::Assistant,
                text,
                ..
            } => Some(&**text),
            _ => None,
        })?;
        let o = outcome(&ChildReport {
            ok: true,
            reply: Some(reply),
            ..ChildReport::default()
        });
        let said = reports::sentence(&o.line);
        Some(match o.question {
            Some(q) if said.is_empty() => q,
            Some(q) => format!("{said} {q}"),
            None => said.to_owned(),
        })
    }
}

fn card(edge: Hsla, pal: &Palette) -> Div {
    div()
        .group("card")
        .flex()
        .flex_col()
        .rounded(px(12.))
        .bg(pal.card)
        .border_1()
        .border_color(edge)
        .overflow_hidden()
}

/// An answer in a report, and whether the main agent passed it on.
fn given(answer: &str) -> (&str, bool) {
    let passed = answer.strip_prefix(PASSED_ON);
    (passed.unwrap_or(answer), passed.is_some())
}

/// What the user answered, below the reply.
fn told(answers: &[(String, Option<String>)], pal: &Palette) -> Option<Div> {
    if answers.is_empty() {
        return None;
    }
    let all = answers.iter().map(|(question, answer)| {
        let said = match answer {
            Some(answer) => {
                let (answer, passed) = given(answer);
                let note = passed.then(|| {
                    div()
                        .text_size(px(text::SM))
                        .text_color(pal.muted_fg)
                        .child(NOT_CONFIRMED)
                });
                div()
                    .child(
                        div()
                            .when(!passed, |d| d.font_weight(FontWeight::MEDIUM))
                            .child(visible(answer)),
                    )
                    .children(note)
            }
            None => div().text_color(pal.muted_fg).child("Not answered"),
        };
        div().child(div().child(visible(question))).child(said)
    });
    Some(
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px_3()
            .py(px(10.))
            .border_t_1()
            .border_color(pal.border)
            .bg(pal.accent.opacity(0.3))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(
                match answers.iter().flat_map(|(_, a)| a).any(|a| given(a).1) {
                    true => "Answers",
                    false => "Your answers",
                },
            ))
            .children(all),
    )
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use bunshn_client::asks::QUIET;
    use bunshn_client::workers::State;
    use bunshn_protocol::{
        ApprovalId, ChildReport, Document, Event, Question, QuestionOption, Request, Role,
        ShownPlace, Thread, ThreadId, ThreadOrigin, ThreadStatus, TurnId, TurnInfo,
    };
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{
        Bounds, Entity, Focusable as _, KeyUpEvent, Keystroke, ListOffset, Modifiers, Pixels,
        TestAppContext, VisualTestContext, point, px, size,
    };

    use super::{Passed, Report, given};
    use crate::timeline::{ApprovalItem, Item, Row, TimelineState, TlRow};
    use crate::{BunshnApp, drawn};

    fn uuid(n: i64) -> String {
        format!("01890a5d-ac96-774b-bcce-{n:012}")
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn turn(id: &str, n: i64, began: i64, ended: Option<i64>) -> TurnInfo {
        TurnInfo {
            turn_id: TurnId(format!("{id}-{n}")),
            thread_id: ThreadId(id.into()),
            started_at: began,
            finished_at: ended,
            ok: ended.map(|_| true),
            has_checkpoint: false,
            reverted: false,
            files_changed: 0,
            additions: 0,
            deletions: 0,
            usage: None,
        }
    }

    /// The request that was made at `ms`: its id says so.
    fn asked_then(ms: i64) -> ApprovalId {
        let (high, low) = (ms >> 16, ms & 0xffff);
        ApprovalId(format!("{high:08x}-{low:04x}-7000-8000-000000000000"))
    }

    fn sub(n: i64, status: ThreadStatus) -> Thread {
        Thread {
            id: ThreadId(uuid(n)),
            title: format!("Work {n}"),
            parent_id: Some(ThreadId("t1".into())),
            origin: Some(ThreadOrigin::Agent),
            status,
            created_at: 1000,
            ..drawn::working(n)
        }
    }

    fn said(n: i64, reply: &str, document: Option<Document>) -> String {
        let (title, id) = (format!("Work {n}"), uuid(n));
        let report = ChildReport {
            title: &title,
            id: &id,
            ok: true,
            reply: Some(reply),
            document,
            ..Default::default()
        };
        report.to_string()
    }

    fn question(text: &str) -> Question {
        let option = |label: &str| QuestionOption {
            label: label.into(),
            description: String::new(),
        };
        Question {
            header: String::new(),
            question: text.into(),
            options: vec![option("Yes"), option("No")],
            multi_select: false,
            allow_other: true,
        }
    }

    type Asked = async_channel::Receiver<crate::net::Cmd>;

    /// A main thread with these messages, a minute apart, and its sub-threads.
    fn main_thread(
        subs: Vec<Thread>,
        messages: Vec<(Role, String)>,
        cx: &mut TestAppContext,
    ) -> (Entity<BunshnApp>, Asked, &mut VisualTestContext) {
        let (app, cx) = drawn::main_window(cx);
        cx.simulate_resize(size(px(1400.), px(900.)));
        let (cmds, asked) = async_channel::unbounded();
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.envs[0].cmds = cmds;
            app.envs[0].status = crate::net::Status::Connected;
            app.put_project(env, drawn::project("p", "t1"));
            app.threads = vec![drawn::working(1)].into();
            app.threads[0].status = ThreadStatus::Idle;
            app.threads.extend(subs);
            app.select(ThreadId("t1".into()), window, cx);
            app.loading = false;
            for (n, (role, text)) in messages.into_iter().enumerate() {
                let at = 60_000 * (n as i64 + 1);
                if role == Role::User {
                    app.turns.push(turn("t1", n as i64, at, Some(at + 1)));
                }
                app.tl.items.push(Item::message(role, text, at));
            }
            app.stick_bottom();
            cx.notify();
        });
        draw(cx);
        draw(cx);
        (app, asked, cx)
    }

    /// A sub-thread asks these questions.
    fn asks(
        app: &Entity<BunshnApp>,
        n: i64,
        at: i64,
        questions: Vec<Question>,
        cx: &mut VisualTestContext,
    ) -> ApprovalId {
        let (thread_id, id) = (ThreadId(uuid(n)), asked_then(at));
        app.update_in(cx, |app, window, cx| {
            let mut tl = TimelineState::default();
            tl.items
                .push(Item::message(Role::User, "Do it".into(), 1000));
            tl.items.push(Item::message(
                Role::Assistant,
                "Two things are open.".into(),
                2000,
            ));
            tl.items.push(Item::Approval(ApprovalItem::new(
                id.clone(),
                None,
                "ask_user".into(),
                String::new(),
                "{}".into(),
            )));
            tl.apply(Event::QuestionAsked {
                thread_id: thread_id.clone(),
                approval_id: id.clone(),
                questions,
            });
            app.kids.tl.insert(thread_id.clone(), tl);
            for t in app.threads.iter_mut().filter(|t| t.id == thread_id) {
                t.status = ThreadStatus::NeedsYou;
            }
            app.ensure_question_inputs(window, cx);
            app.sync_kid_list();
            for p in &app.kids.panes.open {
                p.view.update(cx, |_, cx| cx.notify());
            }
            cx.notify();
        });
        draw(cx);
        draw(cx);
        id
    }

    /// The open thread asks itself.
    fn own_asks(
        app: &Entity<BunshnApp>,
        at: i64,
        questions: Vec<Question>,
        cx: &mut VisualTestContext,
    ) -> ApprovalId {
        let id = asked_then(at);
        app.update_in(cx, |app, window, cx| {
            app.tl.items.push(Item::Approval(ApprovalItem::new(
                id.clone(),
                None,
                "ask_user".into(),
                String::new(),
                "{}".into(),
            )));
            app.tl.apply(Event::QuestionAsked {
                thread_id: ThreadId("t1".into()),
                approval_id: id.clone(),
                questions,
            });
            app.threads[0].status = ThreadStatus::NeedsYou;
            app.ensure_question_inputs(window, cx);
            cx.notify();
        });
        draw(cx);
        draw(cx);
        id
    }

    /// The chat of a sub-thread, beside the open one.
    fn beside(app: &Entity<BunshnApp>, n: i64, cx: &mut VisualTestContext) {
        app.update_in(cx, |app, window, cx| {
            app.open_sub(&ThreadId(uuid(n)), window, cx)
        });
        draw(cx);
        draw(cx);
    }

    /// What went to the server since. The senders are kept: a dropped one reads as a lost connection.
    fn sent(asked: &Asked) -> Vec<Request> {
        let all = std::iter::from_fn(|| asked.try_recv().ok());
        all.map(|c| {
            std::mem::forget(c.reply);
            c.req
        })
        .collect()
    }

    fn read_marks(asked: &Asked) -> Vec<ThreadId> {
        let all = sent(asked).into_iter().filter_map(|r| match r {
            Request::MarkRead { thread_id } => Some(thread_id),
            _ => None,
        });
        all.collect()
    }

    fn bounds(name: String, cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
        cx.debug_bounds(Box::leak(name.into_boxed_str()))
    }

    fn click(name: String, cx: &mut VisualTestContext) {
        let at = bounds(name.clone(), cx).unwrap_or_else(|| panic!("no {name}"));
        cx.simulate_click(at.origin + point(px(60.), px(12.)), Modifiers::none());
        draw(cx);
        draw(cx);
    }

    fn message_key(app: &Entity<BunshnApp>, ix: usize, cx: &mut VisualTestContext) -> u64 {
        app.read_with(cx, |app, _| app.tl.items[ix].key())
    }

    #[core::prelude::v1::test]
    fn a_card_says_what_the_stored_report_says() {
        let id = uuid(1);
        let read = |end: &str| {
            let text = format!("[Bunshn] Child thread \u{201c}Work\u{201d} ({id}) {end}");
            Report::read(&text).expect("a report")
        };
        let old = read(
            "finished. Its reply:\n\n## Blockers\n\n1 **blocker**.\n\nFiles changed in this turn: 2",
        );
        assert_eq!((&*old.title, &*old.outcome.line), ("Work", "1 blocker."));
        assert_eq!((old.id.0.as_str(), old.folds), (&*id, true));
        assert!(old.document.is_none() && old.answers.is_empty());
        let stopped = read("stopped without finishing.");
        assert_eq!(stopped.outcome.state, State::Stopped);
        assert!(!stopped.folds, "there is nothing to open");
        // With what the server adds since.
        let answers = [
            ("Guests?".to_owned(), Some("Yes".to_owned())),
            ("Old page?".to_owned(), None),
        ];
        let block = bunshn_protocol::report_answers(&answers);
        let new = ChildReport {
            title: "Work",
            id: &id,
            ok: true,
            reply: Some("The design is ready."),
            document: Some(Document::File("docs/checkout.md")),
            answers: block.as_deref(),
            why: None,
        };
        let new = Report::read(&new.to_string()).unwrap();
        assert_eq!(new.outcome.line, "The design is ready.");
        assert_eq!(new.answers, answers);
        let file = matches!(&new.document, Some(ShownPlace::File { path, .. }) if path == "docs/checkout.md");
        assert!(file);
        assert!(Report::read("Please look at the report").is_none());
    }

    #[core::prelude::v1::test]
    fn an_answer_that_was_passed_on_is_not_the_users_own() {
        let passed = format!("{}Yes to guests", bunshn_protocol::PASSED_ON);
        let all = [
            ("Guests?".into(), Some("Yes".into())),
            ("Tax?".into(), Some(passed)),
        ];
        let block = bunshn_protocol::report_answers(&all);
        let (title, id) = ("Work", uuid(1));
        let text = ChildReport {
            title,
            id: &id,
            ok: true,
            reply: Some("Ready."),
            document: None,
            answers: block.as_deref(),
            why: None,
        };
        let read = Report::read(&text.to_string()).unwrap();
        let shown = read.answers.iter().map(|(_, a)| given(a.as_ref().unwrap()));
        let shown: Vec<_> = shown.collect();
        assert_eq!(shown, [("Yes", false), ("Yes to guests", true)]);
    }

    /// Whatever the detail of the chat, the user sees what was sent in their name.
    #[gpui_kit::test]
    fn the_main_chat_says_what_was_passed_on(cx: &mut TestAppContext) {
        let id = uuid(100);
        let passed = bunshn_protocol::PassedOn {
            thread: &id,
            title: "Work 100",
            questions: vec!["Guests?", "Old page?"],
            text: "Yes to guests,\nno to the old page",
        };
        let (mid, text) = (passed.message_id(), passed.to_string());
        let line = Passed::read(Role::System, Some(&mid), &text).unwrap();
        assert_eq!(line.title, "Work 100");
        assert_eq!(line.said, "Yes to guests, no to the old page");
        assert_eq!(line.to, "Guests? \u{b7} Old page?");
        // Only the server's own message is one.
        assert!(Passed::read(Role::System, None, &text).is_none());
        assert!(Passed::read(Role::User, Some(&mid), &text).is_none());
        let messages = vec![
            (Role::User, "Yes to guests, no to the old page".into()),
            (Role::Assistant, "One moment.".into()),
        ];
        let (app, _asked, cx) = main_thread(vec![sub(100, ThreadStatus::Idle)], messages, cx);
        app.update(cx, |app, cx| {
            app.tl.apply(Event::MessageAppended {
                thread_id: ThreadId("t1".into()),
                role: Role::System,
                text,
                message_id: Some(mid),
            });
            let after = Item::message(Role::Assistant, "Passed on.".into(), 190_000);
            app.tl.items.push(after);
            cx.notify();
        });
        let key = message_key(&app, 2, cx);
        for detail in crate::settings::ChatDetail::ALL {
            app.update(cx, |app, cx| {
                app.settings.chat_detail = detail;
                cx.notify();
            });
            draw(cx);
            draw(cx);
            let line = bounds(format!("passed-{key}"), cx).expect("the line");
            assert!(line.size.height < px(24.), "one line: {detail:?}");
        }
    }

    #[gpui_kit::test]
    fn a_report_opens_and_folds_in_its_place(cx: &mut TestAppContext) {
        let long = "It went through.\n\n".repeat(60);
        let filler = || (Role::Assistant, "All is well. ".repeat(200));
        let mut kid = sub(100, ThreadStatus::Idle);
        kid.unread_at = Some(1);
        kid.parent_id = None;
        let messages = vec![
            (Role::User, said(100, "An earlier one.", None)),
            filler(),
            (Role::User, said(100, &long, None)),
            (Role::Assistant, "Next is the review.".into()),
        ];
        let (app, asked, cx) = main_thread(vec![kid], messages, cx);
        sent(&asked);
        let key = message_key(&app, 2, cx);
        let (card, foot) = (format!("report-{key}"), format!("report-foot-{key}"));
        let before = bounds(card.clone(), cx).expect("the card is in view");
        assert!(bounds(foot.clone(), cx).is_none());
        click(card.clone(), cx);
        let open = bounds(card.clone(), cx).expect("still in view");
        assert_eq!(open.top(), before.top(), "the chat does not jump");
        assert_eq!(read_marks(&asked), [ThreadId(uuid(100))], "it is read");
        // Another message arrives while the user reads.
        app.update(cx, |app, cx| {
            let more = Item::message(Role::Assistant, "One more thing. ".repeat(100), 600_000);
            app.tl.items.push(more);
            cx.notify();
        });
        draw(cx);
        draw(cx);
        assert_eq!(bounds(card.clone(), cx).unwrap().top(), before.top());
        // Folded from its end, the card is in view.
        app.update(cx, |app, cx| {
            let row = |r: &TlRow| matches!(r.row, Row::User(a, _) if a.key == key);
            let item_ix = app.tl_rows.iter().position(row).unwrap();
            app.tl_list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(900.),
            });
            cx.notify();
        });
        draw(cx);
        assert!(bounds(card.clone(), cx).is_none_or(|b| b.bottom() < px(0.)));
        app.update(cx, |app, cx| app.fold_report(key, false, None, cx));
        draw(cx);
        draw(cx);
        let folded = bounds(card, cx).expect("the card is back");
        assert!(folded.top() >= px(0.) && folded.bottom() < px(900.));
        assert!(bounds(foot, cx).is_none());
    }

    /// Only the latest report of a sub-thread can be new.
    #[gpui_kit::test]
    fn an_earlier_report_marks_nothing_as_read(cx: &mut TestAppContext) {
        let mut kid = sub(100, ThreadStatus::Idle);
        kid.unread_at = Some(1);
        kid.parent_id = None;
        let page = Some(Document::Page(7));
        let messages = vec![
            (Role::User, said(100, "The first.", None)),
            (Role::User, said(100, "The second.", page)),
        ];
        let (app, asked, cx) = main_thread(vec![kid], messages, cx);
        sent(&asked);
        let [old, new] = [0, 1].map(|ix| message_key(&app, ix, cx));
        click(format!("report-{old}"), cx);
        assert_eq!(read_marks(&asked), []);
        click(format!("document-{new}"), cx);
        assert_eq!(read_marks(&asked), [ThreadId(uuid(100))]);
        let folded = app.read_with(cx, |app, _| !app.tl.group_open.contains_key(&new));
        assert!(folded, "the document is not the card");
    }

    #[gpui_kit::test]
    fn cards_show_in_every_detail_of_the_chat(cx: &mut TestAppContext) {
        // The first is gone.
        let subs = vec![sub(101, ThreadStatus::Idle)];
        let messages = vec![(Role::User, said(100, "Ready.", None))];
        let (app, _asked, cx) = main_thread(subs, messages, cx);
        asks(&app, 101, 70_000, vec![question("Guests?")], cx);
        let key = message_key(&app, 0, cx);
        for detail in crate::settings::ChatDetail::ALL {
            app.update(cx, |app, cx| {
                app.settings.chat_detail = detail;
                cx.notify();
            });
            draw(cx);
            draw(cx);
            assert!(bounds(format!("report-{key}"), cx).is_some(), "{detail:?}");
            assert!(bounds("asking".into(), cx).is_some(), "{detail:?}");
        }
    }

    #[gpui_kit::test]
    fn questions_on_a_card_go_one_by_one(cx: &mut TestAppContext) {
        let messages = vec![(Role::Assistant, "They are at work.".into())];
        let (app, asked, cx) = main_thread(vec![sub(100, ThreadStatus::Idle)], messages, cx);
        let two = vec![question("Guests?"), question("Old page?")];
        let id = asks(&app, 100, 70_000, two.clone(), cx);
        let at = |cx: &mut VisualTestContext| {
            app.read_with(cx, |app, cx| {
                let ask = app.kids.tl[&ThreadId(uuid(100))].first_approval();
                app.question_page(ask.unwrap(), cx).at
            })
        };
        let on = |cx: &mut VisualTestContext| {
            app.update(cx, |app, cx| app.question_on(id.clone(), cx));
            draw(cx);
        };
        let pick = |q: usize, label: &str, cx: &mut VisualTestContext| {
            app.update(cx, |app, cx| app.toggle_pick(&id, q, label, false, cx));
            draw(cx);
        };
        let answered = || {
            let all = sent(&asked).into_iter();
            all.filter(|r| matches!(r, Request::AnswerQuestion { .. }))
                .count()
        };
        let wait = || std::thread::sleep(QUIET + Duration::from_millis(20));
        assert_eq!(at(cx), 0);
        wait();
        on(cx);
        assert_eq!(at(cx), 0, "it has no answer yet");
        pick(0, "Yes", cx);
        assert_eq!(at(cx), 0, "a pick alone does not go on");
        // A double click on "Next" is one.
        pick(1, "No", cx);
        on(cx);
        on(cx);
        assert_eq!((at(cx), answered()), (1, 0));
        // Read again, as after another thread was open: the picks are kept.
        asks(&app, 100, 70_000, two, cx);
        assert_eq!(at(cx), 1);
        wait();
        on(cx);
        assert_eq!(answered(), 1);
    }

    /// A card that has just come up takes no answer, nor does one that stands under a dialog, and
    /// Enter in the message box is never for a sub-thread's question.
    #[gpui_kit::test]
    fn a_stray_key_answers_no_card(cx: &mut TestAppContext) {
        let messages = vec![(Role::Assistant, "They are at work.".into())];
        let (app, asked, cx) = main_thread(vec![sub(100, ThreadStatus::Idle)], messages, cx);
        beside(&app, 100, cx);
        app.update_in(cx, |app, window, cx| {
            app.input.update(cx, |i, cx| i.focus(window, cx));
        });
        let id = asks(&app, 100, 70_000, vec![question("Guests?")], cx);
        let card = bounds("request".into(), cx).expect("the card is beside the chat");
        cx.simulate_mouse_move(card.center(), None, Modifiers::none());
        // It was not there before, and then it was another one.
        let id = {
            let _ = id;
            asks(&app, 100, 80_000, vec![question("Tax?")], cx)
        };
        let boxed = |cx: &mut VisualTestContext| {
            app.update_in(cx, |app, window, cx| {
                app.input.read(cx).focus_handle(cx).is_focused(window)
            })
        };
        assert!(boxed(cx), "the card does not take the keyboard");
        let answers = || {
            let all = sent(&asked).into_iter();
            all.filter(|r| {
                matches!(
                    r,
                    Request::AnswerQuestion { .. } | Request::AnswerApproval { .. }
                )
            })
            .count()
        };
        app.update(cx, |app, cx| {
            assert!(!app.may_answer(&id), "it has just come up");
            app.toggle_pick(&id, 0, "Yes", false, cx);
        });
        cx.simulate_keystrokes("enter");
        cx.simulate_keystrokes("escape");
        std::thread::sleep(QUIET + Duration::from_millis(20));
        app.update(cx, |_, cx| cx.notify());
        draw(cx);
        cx.simulate_keystrokes("enter");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(answers(), 0);
    }

    /// Tab reaches the buttons of the card, also behind a dialog.
    #[gpui_kit::test]
    fn a_card_takes_no_key_beside_a_dialog(cx: &mut TestAppContext) {
        for beside in [true, false] {
            let mut answers = Vec::new();
            for back in 1..=6 {
                let subs = vec![sub(100, ThreadStatus::Idle)];
                let messages = vec![(Role::Assistant, "They are at work.".into())];
                let (app, asked, cx) = main_thread(subs, messages, cx);
                let id = own_asks(&app, 70_000, vec![question("Guests?")], cx);
                app.update_in(cx, |app, window, cx| {
                    app.toggle_pick(&id, 0, "Yes", false, cx);
                    // The card has been there for long enough.
                    app.below.moved = None;
                    app.input.update(cx, |i, cx| i.focus(window, cx));
                });
                draw(cx);
                if beside {
                    app.update_in(cx, |app, window, cx| {
                        app.open_beside(window, cx, |window, cx| {
                            window.open_alert_dialog(cx, |alert, _, _| {
                                alert.title("Start?").confirm()
                            })
                        });
                    });
                    draw(cx);
                }
                for _ in 0..back {
                    cx.update(|window, cx| window.focus_prev(cx));
                    draw(cx);
                }
                assert_eq!(cx.update(|window, cx| window.has_active_dialog(cx)), beside);
                cx.simulate_keystrokes("enter");
                cx.simulate_event(KeyUpEvent {
                    keystroke: Keystroke::parse("enter").unwrap(),
                });
                cx.run_until_parked();
                for r in sent(&asked) {
                    match r {
                        Request::AnswerQuestion { .. } => answers.push("submit"),
                        Request::AnswerApproval { .. } => answers.push("decline"),
                        _ => {}
                    }
                }
            }
            match beside {
                true => assert_eq!(answers, [""; 0]),
                false => assert_eq!(answers, ["decline", "submit"]),
            }
        }
    }

    /// The steps of a turn fold as it ends, and the card moves with them: a press that is under way
    /// is not for what comes under the pointer.
    #[gpui_kit::test]
    fn a_card_that_slides_under_the_pointer_takes_no_answer(cx: &mut TestAppContext) {
        let messages = vec![(Role::Assistant, "All is well. ".repeat(400))];
        let (app, _asked, cx) = main_thread(vec![sub(100, ThreadStatus::Idle)], messages, cx);
        let id = own_asks(&app, 70_000, vec![question("Guests?")], cx);
        std::thread::sleep(QUIET + Duration::from_millis(20));
        let before = bounds("request".into(), cx).expect("the card is in view");
        // Where it is after it went up, too.
        let pointer = before.origin + point(px(60.), px(30.));
        cx.simulate_mouse_move(pointer, None, Modifiers::none());
        draw(cx);
        assert!(app.read_with(cx, |app, _| app.may_answer(&id)));
        app.update(cx, |app, cx| {
            let more = Item::message(Role::Assistant, "One more thing.".into(), 80_000);
            app.tl.items.push(more);
            cx.notify();
        });
        draw(cx);
        let slid = bounds("request".into(), cx).is_none_or(|b| b.top() != before.top());
        assert!(slid, "the case is still there");
        assert!(!app.read_with(cx, |app, _| app.may_answer(&id)));
    }

    fn wait(cx: &mut VisualTestContext) {
        std::thread::sleep(QUIET + Duration::from_millis(20));
        draw(cx);
    }

    /// The pointer rests in the chat: every card that comes to stand there waits first, whichever
    /// card moved and why.
    #[gpui_kit::test]
    fn a_card_that_comes_under_a_resting_pointer_waits(cx: &mut TestAppContext) {
        let messages = vec![(Role::Assistant, "They are at work.".into())];
        let subs = (100..103).map(|n| sub(n, ThreadStatus::Idle)).collect();
        let (app, _asked, cx) = main_thread(subs, messages, cx);
        let first = own_asks(&app, 70_000, vec![question("Guests?")], cx);
        let card = bounds("request".into(), cx).expect("the card is in view");
        cx.simulate_mouse_move(card.center(), None, Modifiers::none());
        wait(cx);
        let live = |id: &ApprovalId, cx: &mut VisualTestContext| {
            app.read_with(cx, |app, _| app.may_answer(id))
        };
        assert!(live(&first, cx));
        // It is answered elsewhere, and another request stands there next.
        let own = ApprovalId("own".into());
        app.update(cx, |app, cx| {
            app.tl.items.pop();
            for t in &mut app.threads {
                t.status = ThreadStatus::Idle;
            }
            let ask = ApprovalItem::new(
                own.clone(),
                None,
                "Bash".into(),
                "ls\n".repeat(40),
                "{}".into(),
            );
            app.tl.items.push(Item::Approval(ask));
            cx.notify();
        });
        draw(cx);
        draw(cx);
        assert!(!live(&own, cx), "Allow once can be under the pointer now");
        wait(cx);
        assert!(live(&own, cx), "it does not wait for ever");
    }

    /// The first card stays where it is, and the second goes up under the pointer.
    #[gpui_kit::test]
    fn the_second_card_is_watched_too(cx: &mut TestAppContext) {
        let messages = vec![(Role::Assistant, "They are at work.".into())];
        let subs = vec![sub(100, ThreadStatus::Idle), sub(101, ThreadStatus::Idle)];
        let (app, _asked, cx) = main_thread(subs, messages, cx);
        own_asks(&app, 70_000, vec![question("Guests?")], cx);
        let between = Item::message(Role::Assistant, "A word.\n\n".repeat(4), 80_000);
        app.update(cx, |app, _| app.tl.items.push(between));
        let second = own_asks(&app, 90_000, vec![question("Tax?")], cx);
        // The last one drawn has the name.
        let card = bounds("request".into(), cx).expect("the card is in view");
        cx.simulate_mouse_move(card.center(), None, Modifiers::none());
        wait(cx);
        assert!(app.read_with(cx, |app, _| app.may_answer(&second)));
        app.update(cx, |app, cx| {
            app.tl_list.pause_following_tail();
            app.tl.items[2] = Item::message(Role::Assistant, "A word.".into(), 80_000);
            cx.notify();
        });
        draw(cx);
        let now = bounds("request".into(), cx).expect("still in view");
        assert_ne!(now.top(), card.top(), "the case is still there");
        assert!(!app.read_with(cx, |app, _| app.may_answer(&second)));
    }

    /// What is over the card goes, as by a double click: the second press is not for the card.
    #[gpui_kit::test]
    fn a_card_that_was_covered_waits(cx: &mut TestAppContext) {
        let messages = vec![(Role::Assistant, "They are at work.".into())];
        let (app, _asked, cx) = main_thread(vec![sub(100, ThreadStatus::Idle)], messages, cx);
        let id = own_asks(&app, 70_000, vec![question("Guests?")], cx);
        let card = bounds("request".into(), cx).expect("the card is in view");
        cx.simulate_mouse_move(card.center(), None, Modifiers::none());
        let live = |cx: &mut VisualTestContext| app.read_with(cx, |app, _| app.may_answer(&id));
        let show = |view: crate::View, cx: &mut VisualTestContext| {
            app.update(cx, |app, cx| {
                app.view = view;
                cx.notify();
            });
            draw(cx);
        };
        wait(cx);
        assert!(live(cx));
        show(crate::View::Overview, cx);
        show(crate::View::Chat, cx);
        assert!(!live(cx));
        wait(cx);
        app.update_in(cx, |app, window, cx| {
            app.open_beside(window, cx, |window, cx| {
                window.open_alert_dialog(cx, |alert, _, _| alert.title("Start?").confirm())
            });
        });
        draw(cx);
        assert!(live(cx), "nothing pauses while it is covered");
        cx.update(|window, cx| window.close_dialog(cx));
        draw(cx);
        draw(cx);
        assert!(!live(cx));
    }

    /// The second press of a double click on "Next" lands on what comes up there.
    #[gpui_kit::test]
    fn a_question_that_has_just_come_up_takes_no_pick(cx: &mut TestAppContext) {
        let messages = vec![(Role::Assistant, "They are at work.".into())];
        let (app, _asked, cx) = main_thread(vec![sub(100, ThreadStatus::Idle)], messages, cx);
        let two = vec![question("Guests?"), question("Old page?")];
        let id = own_asks(&app, 70_000, two, cx);
        let press = |q: usize, cx: &mut VisualTestContext| {
            let at = bounds(format!("pick-{q}-0"), cx).expect("an option");
            cx.simulate_click(at.origin + point(px(8.), px(8.)), Modifiers::none());
            draw(cx);
        };
        let picked = |q: usize, cx: &mut VisualTestContext| {
            app.update(cx, |app, _| {
                let a = app.question_mut(&id).unwrap();
                !a.picks[q].is_empty()
            })
        };
        press(0, cx);
        assert!(picked(0, cx));
        app.update(cx, |app, cx| app.question_on(id.clone(), cx));
        draw(cx);
        press(1, cx);
        assert!(!picked(1, cx));
        wait(cx);
        press(1, cx);
        assert!(picked(1, cx));
        app.update(cx, |app, cx| app.question_back(&id, cx));
        assert!(!app.read_with(cx, |app, _| app.may_answer(&id)));
    }

    /// "Send now" puts a report into the turn that runs.
    #[gpui_kit::test]
    fn a_report_that_was_sent_into_a_turn_is_a_card(cx: &mut TestAppContext) {
        let messages = vec![
            (Role::User, "Go on".into()),
            (Role::Assistant, "One moment.".into()),
            (Role::User, said(100, "Ready.", None)),
        ];
        let (app, _asked, cx) = main_thread(Vec::new(), messages, cx);
        app.update(cx, |app, cx| {
            app.turns.pop();
            if let Some(Item::Msg { steered, .. }) = app.tl.items.last_mut() {
                *steered = true;
            }
            cx.notify();
        });
        draw(cx);
        draw(cx);
        let key = message_key(&app, 2, cx);
        app.read_with(cx, |app, _| {
            let its = |r: &TlRow| matches!(r.row, Row::Item(a) if a.key == key);
            assert!(app.tl_rows.iter().any(its), "the case is still there");
        });
        click(format!("report-{key}"), cx);
        assert!(bounds(format!("report-foot-{key}"), cx).is_some());
    }

    /// While a newer report waits in the queue, the one in the chat is not what is unread.
    #[gpui_kit::test]
    fn a_report_that_waits_stays_unread(cx: &mut TestAppContext) {
        let mut kid = sub(100, ThreadStatus::Idle);
        kid.unread_at = Some(1);
        kid.parent_id = None;
        let messages = vec![(Role::User, said(100, "The first.", None))];
        let (app, asked, cx) = main_thread(vec![kid], messages, cx);
        let main = ThreadId("t1".into());
        app.update(cx, |app, cx| {
            let waits = bunshn_protocol::QueuedPrompt {
                thread_id: main.clone(),
                id: 1,
                text: said(100, "The second.", None),
                user: false,
            };
            app.queued.insert(main.clone(), vec![waits]);
            cx.notify();
        });
        draw(cx);
        sent(&asked);
        let key = message_key(&app, 0, cx);
        click(format!("report-{key}"), cx);
        assert_eq!(read_marks(&asked), []);
        // It was taken out of the queue.
        app.update(cx, |app, cx| {
            app.queued.clear();
            cx.notify();
        });
        draw(cx);
        click(format!("report-{key}"), cx);
        assert_eq!(read_marks(&asked), [ThreadId(uuid(100))]);
    }

    /// Esc on the card of a sub-thread is no word on what the open thread asks.
    #[gpui_kit::test]
    fn esc_on_a_card_denies_nothing_else(cx: &mut TestAppContext) {
        for on_card in [true, false] {
            let messages = vec![(Role::Assistant, "They are at work.".into())];
            let (app, asked, cx) = main_thread(vec![sub(100, ThreadStatus::Idle)], messages, cx);
            let id = asks(&app, 100, 70_000, vec![question("Guests?")], cx);
            beside(&app, 100, cx);
            app.update_in(cx, |app, window, cx| {
                app.tl.items.push(Item::Approval(ApprovalItem::new(
                    ApprovalId("own".into()),
                    None,
                    "Bash".into(),
                    "ls".into(),
                    "{}".into(),
                )));
                let other = app.question_mut(&id).unwrap().other[0].clone().unwrap();
                match on_card {
                    true => other.update(cx, |i, cx| i.focus(window, cx)),
                    false => app.input.update(cx, |i, cx| i.focus(window, cx)),
                }
                cx.notify();
            });
            draw(cx);
            wait(cx);
            sent(&asked);
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
            let denied = sent(&asked).into_iter();
            let denied = denied.filter(|r| matches!(r, Request::AnswerApproval { .. }));
            assert_eq!(denied.count(), usize::from(!on_card));
        }
    }

    /// A title says nothing in the place of the answer, however long it is.
    #[gpui_kit::test]
    fn a_title_does_not_stand_for_the_answer(cx: &mut TestAppContext) {
        let id = uuid(100);
        let title = format!("Work\u{201d}: Yes, delete it {}", "all ".repeat(60));
        let passed = bunshn_protocol::PassedOn {
            thread: &id,
            title: &title,
            questions: vec!["Delete it?"],
            text: "No",
        };
        let (mid, text) = (passed.message_id(), passed.to_string());
        let messages = vec![(Role::Assistant, "One moment.".into())];
        let (app, _asked, cx) = main_thread(vec![sub(100, ThreadStatus::Idle)], messages, cx);
        app.update(cx, |app, cx| {
            app.tl.apply(Event::MessageAppended {
                thread_id: ThreadId("t1".into()),
                role: Role::System,
                text,
                message_id: Some(mid),
            });
            cx.notify();
        });
        draw(cx);
        draw(cx);
        let key = message_key(&app, 1, cx);
        let title = bounds(format!("passed-title-{key}"), cx).expect("the title");
        let said = bounds(format!("passed-said-{key}"), cx).expect("the answer");
        assert!(title.size.width <= px(200.) && said.left() >= title.right());
        assert!(said.size.width > px(8.), "it is not cut off");
    }

    /// The rows for sub-threads in the chat: whether each is unfolded, and how many it has.
    fn batches(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) -> Vec<(bool, usize)> {
        app.read_with(cx, |app, _| {
            let rows = app.tl_rows.iter().filter_map(|r| match r.row {
                Row::Subs(key, open) => Some((open, app.kids.batches[&key].len())),
                _ => None,
            });
            rows.collect()
        })
    }

    /// What was started in one turn of the user's is one line. It unfolds when all are done.
    #[gpui_kit::test]
    fn sub_threads_have_one_line_where_they_were_started(cx: &mut TestAppContext) {
        let started = |n: i64, at: i64, status| Thread {
            created_at: at,
            ..sub(n, status)
        };
        let (idle, works) = (ThreadStatus::Idle, ThreadStatus::Working);
        let subs = vec![
            started(100, 61_000, idle),
            started(101, 62_000, works),
            // After a report, still for what the user asked first.
            started(102, 181_000, idle),
            started(103, 241_000, idle),
        ];
        let messages = vec![
            (Role::User, "Build it".into()),
            (Role::Assistant, "Started.".into()),
            (
                Role::User,
                said(100, "The first part is in. It took long.", None),
            ),
            (Role::User, "And the rest".into()),
        ];
        let (app, asked, cx) = main_thread(subs, messages, cx);
        assert_eq!(batches(&app, cx), [(false, 3), (true, 1)]);
        let report = message_key(&app, 2, cx);
        assert!(bounds(format!("report-{report}"), cx).is_none());
        assert!(bounds("sub-Work 103".into(), cx).is_some());
        app.update(cx, |app, cx| {
            app.threads[2].status = idle;
            let mut tl = TimelineState::default();
            let reply = "The first part is in. It took long.";
            tl.items
                .push(Item::message(Role::Assistant, reply.into(), 2000));
            app.kids.tl.insert(ThreadId(uuid(100)), tl);
            app.threads[1].unread_at = Some(1);
            let t = app.threads[1].clone();
            assert_eq!(app.result_of(&t).as_deref(), Some("The first part is in."));
            cx.notify();
        });
        draw(cx);
        draw(cx);
        assert_eq!(batches(&app, cx), [(true, 3), (true, 1)]);
        sent(&asked);
        // A click reads it in the tool.
        click("sub-Work 100".into(), cx);
        let id = ThreadId(uuid(100));
        assert!(app.read_with(cx, |app, cx| app.kid_beside(&id, cx)));
        assert_eq!(read_marks(&asked), [id]);
    }

    /// The report is no card here, so the line says what the user answered.
    #[gpui_kit::test]
    fn the_line_of_a_sub_thread_says_what_the_user_answered(cx: &mut TestAppContext) {
        let passed = format!("{}No", bunshn_protocol::PASSED_ON);
        let block = bunshn_protocol::report_answers(&[
            ("Guests?".into(), Some("Yes".into())),
            ("Tax?".into(), Some(passed)),
            ("Old page?".into(), None),
        ]);
        let id = uuid(100);
        let report = ChildReport {
            title: "Work 100",
            id: &id,
            ok: true,
            reply: Some("Ready."),
            document: None,
            answers: block.as_deref(),
            why: None,
        };
        let messages = vec![
            (Role::User, "Write it up".into()),
            (Role::User, report.to_string()),
        ];
        let mut kid = sub(100, ThreadStatus::Idle);
        kid.created_at = 61_000;
        let (app, _asked, cx) = main_thread(vec![kid], messages, cx);
        let said = app.read_with(cx, |app, _| app.answered_line(&app.threads[1]));
        assert_eq!(said.as_deref(), Some("You answered: Guests? Yes"));
        assert!(bounds("sub-answered-Work 100".into(), cx).is_some());
    }

    #[gpui_kit::test]
    fn the_line_of_a_sub_thread_opens_its_document(cx: &mut TestAppContext) {
        let messages = vec![
            (Role::User, "Write it up".into()),
            (Role::User, said(100, "Done.", Some(Document::Page(7)))),
        ];
        let mut kid = sub(100, ThreadStatus::Idle);
        kid.created_at = 61_000;
        kid.unread_at = Some(1);
        let (app, asked, cx) = main_thread(vec![kid], messages, cx);
        sent(&asked);
        let key = crate::timeline::hash(&uuid(100));
        let at = bounds(format!("document-{key}"), cx)
            .expect("the link")
            .center();
        cx.simulate_click(at, Modifiers::none());
        draw(cx);
        let id = ThreadId(uuid(100));
        assert_eq!(read_marks(&asked), std::slice::from_ref(&id));
        assert!(!app.read_with(cx, |app, cx| app.kid_beside(&id, cx)));
    }

    /// Also in the tool a request that has come under the pointer takes no answer yet.
    #[gpui_kit::test]
    fn a_request_that_moves_in_the_tool_waits(cx: &mut TestAppContext) {
        let messages = vec![(Role::Assistant, "They are at work.".into())];
        let (app, _asked, cx) = main_thread(vec![sub(100, ThreadStatus::Idle)], messages, cx);
        let id = asks(&app, 100, 70_000, vec![question("Guests?")], cx);
        beside(&app, 100, cx);
        let card = bounds("request".into(), cx).expect("the card is in view");
        cx.simulate_mouse_move(card.center(), None, Modifiers::none());
        wait(cx);
        wait(cx);
        assert!(app.read_with(cx, |app, _| app.may_answer(&id)));
        app.update(cx, |app, cx| {
            let tl = app.kids.tl.get_mut(&ThreadId(uuid(100))).unwrap();
            let more = Item::message(Role::Assistant, "One more thing.\n\n".repeat(2), 1500);
            tl.items.insert(1, more);
            app.sync_kid_list();
            for p in &app.kids.panes.open {
                p.list.remeasure();
                p.view.update(cx, |_, cx| cx.notify());
            }
            cx.notify();
        });
        draw(cx);
        let now = bounds("request".into(), cx).expect("still in view");
        assert_ne!(now.top(), card.top(), "the case is still there");
        assert!(!app.read_with(cx, |app, _| app.may_answer(&id)));
    }

    /// A main thread like the longest one there is: 475 reports of 148 sub-threads.
    fn long_chat(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) {
        const KIDS: i64 = 148;
        let line = "The change is in and its tests pass; nothing else had to move for it. ";
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, drawn::project("p", "t1"));
            let kid = |n: i64| Thread {
                id: ThreadId(uuid(n)),
                title: format!("Piece of work {n}"),
                parent_id: Some(ThreadId("t1".into())),
                origin: Some(ThreadOrigin::Agent),
                status: ThreadStatus::Idle,
                created_at: n * 1000,
                ..drawn::working(n)
            };
            app.threads = vec![drawn::working(1)].into();
            app.threads[0].status = ThreadStatus::Idle;
            app.threads.extend((100..100 + KIDS).map(kid));
            app.select(ThreadId("t1".into()), window, cx);
            app.loading = false;
            let mut turns: std::collections::HashMap<i64, Vec<TurnInfo>> = Default::default();
            for i in 0..475_i64 {
                let n = 100 + i % KIDS;
                let at = 1_000_000 + i * 60_000;
                let id = uuid(n);
                let reply = format!(
                    "## Result\n\n{}\n\n{}\n\nFiles changed in this turn: 3",
                    line,
                    line.repeat(24)
                );
                let title = format!("Piece of work {n}");
                let report = ChildReport {
                    title: &title,
                    id: &id,
                    ok: true,
                    reply: Some(&reply),
                    ..Default::default()
                };
                app.tl
                    .items
                    .push(Item::message(Role::User, report.to_string(), at));
                app.tl
                    .items
                    .push(Item::message(Role::Assistant, line.repeat(8), at + 1000));
                let its = turns.entry(n).or_default();
                its.push(turn(&id, its.len() as i64, at - 50_000, Some(at)));
                app.turns.push(turn("t1", i, at, Some(at + 1000)));
            }
            for (n, its) in turns {
                let mut tl = TimelineState::default();
                for t in &its {
                    tl.items
                        .push(Item::message(Role::User, "Do it".into(), t.started_at));
                    tl.items.push(Item::message(
                        Role::Assistant,
                        line.repeat(26),
                        t.started_at + 1,
                    ));
                }
                app.kids.tl.insert(ThreadId(uuid(n)), tl);
                app.kids.turns.insert(ThreadId(uuid(n)), its);
            }
            app.stick_bottom();
            cx.notify();
        });
    }

    /// `cargo test --release -p bunshn-desktop draw_time -- --ignored --nocapture`
    #[gpui_kit::test]
    #[ignore = "measures"]
    fn draw_time_of_a_chat_with_475_reports(cx: &mut TestAppContext) {
        let (app, cx) = drawn::main_window(cx);
        cx.simulate_resize(size(px(1400.), px(900.)));
        long_chat(&app, cx);
        for _ in 0..5 {
            draw(cx);
        }
        let median = |mut all: Vec<f64>| {
            all.sort_by(f64::total_cmp);
            all[all.len() / 2]
        };
        let mut sync = Vec::new();
        let mut whole = Vec::new();
        for _ in 0..200 {
            app.update(cx, |app, cx| {
                let start = Instant::now();
                app.sync_timeline(false);
                sync.push(start.elapsed().as_secs_f64() * 1000.);
                cx.notify();
            });
            cx.update(|window, cx| {
                let start = Instant::now();
                window.draw(cx).clear(cx);
                whole.push(start.elapsed().as_secs_f64() * 1000.);
            });
        }
        let rows = app.read_with(cx, |app, _| app.tl_rows.len());
        eprintln!(
            "rows {rows}, rows laid out {:.2} ms, whole window {:.2} ms",
            median(sync),
            median(whole)
        );
    }
}
