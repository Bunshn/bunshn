//! Widgets in the Session tab (`bunshn_client::widgets` reads them). The server says what they
//! hold; Plan is one of them. A server without them leaves the card of `context.rs`.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};

use bunshn_client::widgets::{
    self as form, Board, Held, Kind, Line, Press, State, made_by, shown, took,
};
use bunshn_protocol::{
    EphemeralEvent, MessageTo, Request, Response, Thread, ThreadId, ThreadStatus, WidgetPressed,
};
use gpui_kit::component::{
    Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    menu::{DropdownMenu as _, PopupMenuItem},
    notification::Notification,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde_json::{Value, json};

use crate::BunshnApp;
use crate::cards::glyph;
use crate::context::CardHead;
use crate::env::EnvId;
use crate::panel::tip;
use crate::settings::PanelTab;
use crate::sidebar::{icon, spinner};
use crate::theme::{self, Palette, palette};
use crate::timeline::now_ms;

/// Lines of an open widget, until the user asks for the rest: each is built anew when the tab is.
const FIRST: usize = 100;
/// Among the turned groups: the user asked for the rest.
const ALL: &str = "*";

/// A widget: two computers can give the same id.
type At = (EnvId, String);

fn at(env: &str, id: &str) -> At {
    (env.to_owned(), id.to_owned())
}

#[derive(Default)]
pub(crate) struct Widgets {
    boards: HashMap<EnvId, Board>,
    /// By widget, the groups that the user folded or unfolded.
    turned: HashMap<At, HashSet<String>>,
    /// A fold that the server has not sent back yet, and the revision it was made on.
    folds: HashMap<At, (u64, bool)>,
    /// The press under way: widget and part.
    pressed: Option<(At, String)>,
    /// A time on show will be counted again.
    counts: Cell<bool>,
}

/// What an agent said is at work does not turn for ever: only while the open thread works.
fn seen(w: &Held, state: State, t: &Thread) -> State {
    match state {
        State::Working if w.about.source.is_empty() && t.status != ThreadStatus::Working => {
            State::Current
        }
        other => other,
    }
}

fn state_mark(state: State, step: bool, pal: &Palette) -> Option<AnyElement> {
    let (name, colour) = match state {
        State::Working => return Some(spinner(pal, theme::glyph::MD)),
        State::Done => ("circle-check", pal.success_fg),
        // An interrupted step must not spin.
        State::Current => ("circle-dot", pal.muted_fg),
        State::Skipped => ("circle-minus", pal.muted_fg),
        State::Warning => ("triangle-alert", pal.warning_fg),
        State::Failed => ("circle-x", pal.error_fg),
        State::None if step => ("circle", pal.input),
        State::None => return None,
    };
    Some(glyph(name, theme::glyph::MD, colour).into_any_element())
}

impl BunshnApp {
    /// Look at the widgets of the open thread and its project, and at no others.
    pub(crate) fn widgets_sync(&mut self, cx: &mut Context<Self>) {
        let at = self.selected_thread().map(|t| {
            let env = self.env_of_project(&t.project_id).cfg.id.clone();
            let scopes = vec![form::of_thread(&t.id), form::of_project(&t.project_id)];
            (env, scopes)
        });
        if let Some((env, _)) = &at {
            self.widgets.boards.entry(env.clone()).or_default();
        }
        let asks: Vec<_> = (self.widgets.boards.iter_mut())
            .filter_map(|(env, board)| {
                let here = at.as_ref().filter(|(e, _)| e == env);
                let scopes = here.map(|(_, s)| s.clone()).unwrap_or_default();
                Some((env.clone(), board.look(scopes)?))
            })
            .collect();
        for (env, req) in asks {
            self.ask_widgets(env, req, cx);
        }
    }

    pub(crate) fn widgets_heard(
        &mut self,
        env: EnvId,
        event: &EphemeralEvent,
        cx: &mut Context<Self>,
    ) {
        let board = self.widgets.boards.entry(env.clone()).or_default();
        let (news, ask) = board.heard(event);
        if let Some(req) = ask {
            self.ask_widgets(env, req, cx);
        }
        self.widgets_news(news, cx);
    }

    /// The connection to `env` ended.
    pub(crate) fn widgets_lost(&mut self, env: &str) {
        if let Some(board) = self.widgets.boards.get_mut(env) {
            board.lost();
        }
    }

    fn ask_widgets(&mut self, env: EnvId, req: Request, cx: &mut Context<Self>) {
        let Some(rx) = self.env(&env).and_then(|e| e.dispatch(req)) else {
            return self.widgets_lost(&env);
        };
        cx.spawn(async move |this, cx| {
            let reply = rx.recv().await.ok();
            let _ = this.update(cx, |app, cx| {
                let Some(board) = app.widgets.boards.get_mut(&env) else {
                    return;
                };
                let answer = match reply {
                    Some(Ok(Response::Widgets(w))) => Some(w),
                    _ => None,
                };
                let (news, ask) = board.answered(answer);
                if let Some(req) = ask {
                    app.ask_widgets(env.clone(), req, cx);
                }
                app.move_plan_fold(&env, cx);
                app.widgets_news(news, cx);
            });
        })
        .detach();
    }

    /// Only the Session tab shows them.
    fn widgets_news(&self, news: bool, cx: &mut Context<Self>) {
        if news && self.in_sight(PanelTab::Context) {
            cx.notify();
        }
    }

    /// Whether the card was folded was kept here, before its server kept it. Each server is told
    /// once; the setting stays for those that have no widgets.
    fn move_plan_fold(&mut self, env: &str, cx: &mut Context<Self>) {
        let told = format!("progress:{env}");
        let flipped = &self.settings.cards_flipped;
        if flipped.contains(&told) {
            return;
        }
        let folded = flipped.iter().any(|k| k == "progress");
        let all = self.widgets.boards.get(env).map(Board::all);
        let Some(w) = all.and_then(|all| all.into_iter().find(|w| w.is_plan())) else {
            return;
        };
        let (id, rev) = (w.id.clone(), w.rev);
        if !folded {
            self.settings.cards_flipped.push(told);
            return self.save_settings();
        }
        // Under way already.
        if self.widgets.folds.get(&at(env, &id)) != Some(&(rev, true)) {
            self.fold_widget(env, &id, rev, true, cx);
        }
    }

    fn fold_widget(&mut self, env: &str, id: &str, rev: u64, fold: bool, cx: &mut Context<Self>) {
        self.widgets.folds.insert(at(env, id), (rev, fold));
        self.set_widget(env, id, json!({"fold": fold, "on": "computer"}), cx);
    }

    fn set_widget(&self, env: &str, id: &str, change: Value, cx: &mut Context<Self>) {
        let req = Request::SetWidget {
            id: id.to_owned(),
            change: change.to_string(),
        };
        let Some(rx) = self.env(env).and_then(|e| e.dispatch(req)) else {
            return;
        };
        let (at, folds) = (at(env, id), change["fold"].is_boolean());
        cx.spawn(async move |this, cx| {
            let reply = rx.recv().await.ok();
            let _ = this.update(cx, |app, cx| {
                if !matches!(reply, Some(Ok(_))) {
                    app.widgets.folds.remove(&at);
                } else if folds && app.is_plan(&at) {
                    // From now on its server knows better than the setting.
                    let told = format!("progress:{}", at.0);
                    if !app.settings.cards_flipped.contains(&told) {
                        app.settings.cards_flipped.push(told);
                        app.save_settings();
                    }
                }
                app.on_reply(reply, cx);
            });
        })
        .detach();
    }

    fn is_plan(&self, (env, id): &At) -> bool {
        let board = self.widgets.boards.get(env);
        board.and_then(|b| b.get(id)).is_some_and(Held::is_plan)
    }

    /// The widgets of `t`, in their order, or `None` while its server has not said, or has none to
    /// say: then the tab draws the plan itself.
    pub(crate) fn widgets_of(&self, t: &Thread) -> Option<(EnvId, Vec<&Held>)> {
        let env = self.env_of_project(&t.project_id);
        let board = self.widgets.boards.get(&env.cfg.id)?;
        // Without a connection the last ones stay.
        let has = board.shows() || !env.connected();
        // While the answer is on its way, no card that the user may have hidden.
        let knows = board.knows(&form::of_thread(&t.id)) || board.waits();
        (has && knows).then(|| (env.cfg.id.clone(), board.all()))
    }

    pub(crate) fn render_widgets(
        &self,
        t: &Thread,
        env: &EnvId,
        all: &[&Held],
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut counts = false;
        let on_show = all.iter().filter(|w| !w.about.hidden);
        let out: Vec<_> = on_show
            .map(|w| self.render_widget(t, env, w, &mut counts, cx))
            .collect();
        if counts && !self.widgets.counts.replace(true) {
            cx.spawn(async move |this, cx| {
                let minute = std::time::Duration::from_secs(60);
                cx.background_executor().timer(minute).await;
                let _ = this.update(cx, |app, cx| {
                    app.widgets.counts.set(false);
                    app.widgets_news(true, cx);
                });
            })
            .detach();
        }
        out
    }

    fn render_widget(
        &self,
        t: &Thread,
        env: &EnvId,
        w: &Held,
        counts: &mut bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let own = w.about.maker.is_empty();
        let fold = self.widgets.folds.get(&at(env, &w.id));
        let fold = fold.filter(|(rev, _)| *rev == w.rev);
        let open = !fold.map_or(w.about.folded.0, |(_, fold)| *fold);
        let small = px(theme::text::SM);
        let key = |what: &str| SharedString::from(format!("widget-{}-{what}", w.id));
        let title = div()
            .id(key("title"))
            .min_w_0()
            .truncate()
            .child(w.view.title.clone())
            .when_some(
                w.view.press.clone().filter(|_| w.about.off.is_empty()),
                |d, press| {
                    let (env, id, thread) = (env.clone(), w.id.clone(), t.id.clone());
                    d.cursor_pointer()
                        .hover(|s| s.underline())
                        .on_click(cx.listener(move |app, _, window, cx| {
                            cx.stop_propagation();
                            app.press_widget(&env, &id, &press, None, &thread, window, cx)
                        }))
                },
            );
        let maker = made_by(&w.about, now_ms()).map(|by| {
            // A project's widget is on one of its computers.
            let host = (w.scope.kind == "project").then(|| self.host_of(&t.project_id));
            let by = match host.flatten() {
                Some((host, _)) => format!("{by}, on {host}"),
                None => by,
            };
            let text = div()
                .text_size(px(theme::text::XS))
                .text_color(pal.muted_fg);
            // Under the title, beside the icon.
            text.pl(px(theme::glyph::MD + 8.))
                .font_weight(FontWeight::NORMAL)
                .truncate()
                .child(by)
        });
        let name = div()
            .min_w_0()
            .flex()
            .flex_col()
            .when(!own, |d| d.py(px(8.)).gap(px(2.)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_w_0()
                    // Bunshn's own look as its other cards do.
                    .when(!own, |d| {
                        d.child(glyph(&w.view.icon, theme::glyph::MD, pal.muted_fg))
                    })
                    .child(title)
                    .children(state_mark(seen(w, w.view.state, t), false, &pal)),
            )
            .children(maker);
        let (here, id, rev) = (env.clone(), w.id.clone(), w.rev);
        let head = CardHead {
            id: key("head"),
            title: name.into_any_element(),
            cut: !own,
            summary: (!open || w.view.fact_always).then(|| w.view.fact.clone()),
            menu: Some(self.widget_menu(env, w, cx)),
            reveal: None,
        };
        let body = open.then(|| {
            let none = HashSet::new();
            let turned = self.widgets.turned.get(&at(env, &w.id)).unwrap_or(&none);
            let lines = shown(&w.view.lines, turned);
            let first = match turned.contains(ALL) {
                true => lines.len(),
                false => lines.len().min(FIRST),
            };
            let rest = lines.len() - first;
            let pressed = lines.iter().any(|(l, _)| l.press.is_some());
            let mut rows = div().flex().flex_col();
            for (line, open) in &lines[..first] {
                rows = rows.child(self.widget_line(t, env, w, line, *open, counts, cx));
            }
            let widget = at(env, &w.id);
            rows.when(rest > 0, |d| {
                d.child(
                    div().flex().pt(px(4.)).child(
                        Button::new(key("rest"))
                            .ghost()
                            .xsmall()
                            .label(format!("{rest} more"))
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.turn_group(&widget, ALL, cx);
                            })),
                    ),
                )
            })
            .when(pressed && !w.about.off.is_empty(), |d| {
                let why = div().pt(px(4.)).text_size(small).text_color(pal.muted_fg);
                d.child(why.child(w.about.off.clone()))
            })
            .into_any_element()
        });
        self.card_frame(
            head,
            body,
            move |app, cx| {
                app.fold_widget(&here, &id, rev, open, cx);
                cx.notify();
            },
            cx,
        )
    }

    /// Hide, and remove for what an agent made. On show under the pointer, over the fact.
    fn widget_menu(&self, env: &EnvId, w: &Held, cx: &mut Context<Self>) -> AnyElement {
        let app = cx.entity();
        let (env, id, own) = (env.clone(), w.id.clone(), w.about.maker.is_empty());
        Button::new(SharedString::from(format!("widget-{}-menu", w.id)))
            .icon(icon("ellipsis"))
            .ghost()
            .xsmall()
            .dropdown_menu(move |menu, _, _| {
                let item = |label: &'static str, mark: &str, change: Value| {
                    let (app, env, id) = (app.clone(), env.clone(), id.clone());
                    PopupMenuItem::new(label)
                        .icon(icon(mark))
                        .on_click(move |_, _, cx| {
                            app.update(cx, |app, cx| app.set_widget(&env, &id, change.clone(), cx))
                        })
                };
                menu.item(item("Hide", "eye-off", json!({"hide": true})))
                    .when(!own, |m| {
                        m.item(item("Remove", "trash", json!({"remove": true})))
                    })
            })
            .into_any_element()
    }

    /// The way back for those that the user hid.
    pub(crate) fn hidden_widgets(
        &self,
        env: &EnvId,
        all: &[&Held],
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let hidden = all.iter().filter(|w| w.about.hidden);
        let hidden: Vec<_> = hidden
            .map(|w| (w.id.clone(), SharedString::from(w.view.title.clone())))
            .collect();
        let n = hidden.len();
        let (app, env) = (cx.entity(), env.clone());
        let button = Button::new("hidden-widgets")
            .icon(icon("eye-off"))
            .label(format!("{n} hidden"))
            .ghost()
            .small()
            .tooltip("Show a hidden widget again")
            .dropdown_menu(move |mut menu, _, _| {
                for (id, title) in &hidden {
                    let (app, env, id) = (app.clone(), env.clone(), id.clone());
                    menu =
                        menu.item(PopupMenuItem::new(title.clone()).on_click(move |_, _, cx| {
                            let show = json!({"hide": false});
                            app.update(cx, |app, cx| app.set_widget(&env, &id, show, cx))
                        }));
                }
                menu
            });
        (n > 0).then(|| div().flex().child(button).into_any_element())
    }

    fn turn_group(&mut self, widget: &At, key: &str, cx: &mut Context<Self>) {
        let turned = self.widgets.turned.entry(widget.clone()).or_default();
        if !turned.remove(key) {
            turned.insert(key.to_owned());
        }
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn widget_line(
        &self,
        t: &Thread,
        env: &EnvId,
        w: &Held,
        line: &Line,
        open: bool,
        counts: &mut bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = palette(cx);
        let small = px(theme::text::SM);
        let muted = |text: String| div().text_size(small).text_color(pal.muted_fg).child(text);
        let id = SharedString::from(format!("widget-{}-{}", w.id, line.key));
        let name = id.clone();
        let base = div()
            .id(id.clone())
            .debug_selector(move || name.to_string())
            .min_h(px(26.))
            .pl(px(14. * f32::from(line.depth)))
            .text_size(px(theme::text::MD));
        let row = || div().flex().items_center().gap(px(8.)).min_h(px(26.));
        let button = |press: &Press| {
            let (env, widget, thread) = (env.clone(), w.id.clone(), t.id.clone());
            let busy = self.widgets.pressed.as_ref();
            let busy = busy.is_some_and(|(w, p)| *w == at(&env, &widget) && *p == press.part);
            let off = busy || !w.about.off.is_empty() || !press.disabled.is_empty();
            let does = press.clone();
            let name = format!("{id}-press");
            Button::new(SharedString::from(name.clone()))
                .debug_selector(move || name)
                .label(press.label.clone())
                .outline()
                .xsmall()
                .disabled(off)
                .when(!press.web.is_empty(), |b| b.tooltip(press.web.clone()))
                .on_click(cx.listener(move |app, _, window, cx| {
                    cx.stop_propagation();
                    app.press_widget(&env, &widget, &does, None, &thread, window, cx)
                }))
        };
        // Why it cannot be pressed, else what it brings.
        let beside = |press: &Press| match (&*press.disabled, &*press.warning) {
            ("", "") => None,
            ("", warning) => Some(muted(warning.to_owned()).text_color(pal.warning_fg)),
            (why, _) => Some(muted(why.to_owned())),
        };
        match line.kind {
            Kind::Text => base.py(px(4.)).child(line.title.clone()).into_any_element(),
            Kind::Update => base
                .py(px(4.))
                .text_color(pal.muted_fg)
                .when(!line.note.is_empty(), |d| {
                    d.child(format!("{}: ", line.note))
                })
                .child(line.title.clone())
                .into_any_element(),
            Kind::Notice => base
                .flex()
                .gap(px(8.))
                .py(px(4.))
                .child(div().flex_none().w(px(14.)).pt(px(2.)).child(
                    state_mark(seen(w, line.state, t), false, &pal).unwrap_or_else(|| {
                        glyph("info", theme::glyph::MD, pal.muted_fg).into_any_element()
                    }),
                ))
                .child(div().flex_1().min_w_0().child(line.title.clone()))
                .into_any_element(),
            Kind::Fact => base
                .flex()
                .items_center()
                .gap(px(8.))
                .py(px(4.))
                .child(
                    div()
                        .flex_none()
                        .max_w(relative(0.5))
                        .text_color(pal.muted_fg)
                        .child(line.title.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_right()
                        .child(line.note.clone()),
                )
                .children(state_mark(seen(w, line.state, t), false, &pal))
                .into_any_element(),
            Kind::Group => {
                let (widget, key) = (at(env, &w.id), line.key.clone());
                let chevron = if open {
                    "chevron-down"
                } else {
                    "chevron-right"
                };
                base.cursor_pointer()
                    .on_click(cx.listener(move |app, _, _, cx| app.turn_group(&widget, &key, cx)))
                    .child(
                        row()
                            .child(glyph(chevron, theme::glyph::SM, pal.muted_fg))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(line.title.clone()),
                            )
                            .child(muted(line.note.clone()).flex_none()),
                    )
                    .into_any_element()
            }
            Kind::Button => {
                let press = line.press.clone().unwrap_or_default();
                base.child(
                    row()
                        .py(px(2.))
                        .flex_wrap()
                        .child(button(&press).small())
                        .children(beside(&press)),
                )
                .into_any_element()
            }
            Kind::Row | Kind::Step => {
                let step = line.kind == Kind::Step;
                let runs = line.until.is_none_or(|until| until > now_ms());
                *counts |= runs && (line.since.is_some() || line.until.is_some());
                let tail = [
                    Some(line.note.clone()).filter(|n| !n.is_empty()),
                    took(line.since, line.until, now_ms()),
                ];
                let tail: Vec<String> = tail.into_iter().flatten().collect();
                let dim = step && matches!(line.state, State::None | State::Done | State::Skipped);
                let mark = state_mark(seen(w, line.state, t), step, &pal);
                // A list with no states keeps no empty column for them.
                let mark = mark.map(|m| div().flex_none().w(px(14.)).child(m));
                let whole = line.press.clone().filter(|p| {
                    p.label.is_empty() && p.disabled.is_empty() && w.about.off.is_empty()
                });
                let labelled = line.press.as_ref().filter(|p| !p.label.is_empty());
                let text = row()
                    .children(mark)
                    .child(
                        div()
                            .flex_1()
                            // In a narrow window the note gives way first.
                            .min_w(px(90.))
                            .truncate()
                            .when(dim, |d| d.text_color(pal.muted_fg))
                            .child(line.title.clone()),
                    )
                    .when(!tail.is_empty(), |d| {
                        d.child(
                            muted(tail.join(" \u{b7} "))
                                .min_w_0()
                                .max_w(relative(0.5))
                                .truncate(),
                        )
                    })
                    .children(labelled.map(&button));
                base.child(text)
                    .children(line.press.as_ref().and_then(beside))
                    .when_some(whole, |d, press| {
                        let (env, widget, thread) = (env.clone(), w.id.clone(), t.id.clone());
                        d.cursor_pointer()
                            .rounded(px(4.))
                            .hover(|s| s.bg(pal.accent.opacity(0.5)))
                            .when(!press.web.is_empty(), |d| d.tooltip(tip(press.web.clone())))
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.press_widget(&env, &widget, &press, None, &thread, window, cx)
                            }))
                    })
                    .into_any_element()
            }
        }
    }

    /// The server knows what the press does, and says what is left to do here.
    #[allow(clippy::too_many_arguments)]
    fn press_widget(
        &mut self,
        env: &str,
        id: &str,
        press: &Press,
        confirm: Option<String>,
        thread: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.widgets.pressed.is_some() || !self.env(env).is_some_and(|e| e.connected()) {
            return;
        }
        let req = Request::PressWidget {
            id: id.to_owned(),
            part: press.part.clone(),
            act: press.act,
            values: "{}".into(),
            confirm,
            thread: Some(thread.clone()),
        };
        self.widgets.pressed = Some((at(env, id), press.part.clone()));
        cx.notify();
        let (here, id, press, thread) =
            (env.to_owned(), id.to_owned(), press.clone(), thread.clone());
        self.request_to(env, req, window, cx, move |app, reply, window, cx| {
            app.widgets.pressed = None;
            cx.notify();
            let did = match reply {
                Some(Ok(Response::WidgetPressed(did))) => did,
                Some(Err(e)) => return window.push_notification(Notification::error(e), cx),
                other => return app.on_reply(other, cx),
            };
            match did {
                WidgetPressed::Done => {}
                WidgetPressed::Put { text, files } => {
                    app.add_typed(&MessageTo::Thread(thread), &text, &files, window, cx)
                }
                WidgetPressed::Open { target } => {
                    // Elsewhere it would show the same path of another workspace.
                    if app.selected.as_ref() == Some(&thread) {
                        app.widget_opens(&target, window, cx)
                    }
                }
                WidgetPressed::Ask { text, confirm } => {
                    let view = cx.entity();
                    let what = if press.runs { "Run" } else { "Open" };
                    app.open_beside(window, cx, move |window, cx| {
                        window.open_alert_dialog(cx, move |alert, _, _| {
                            let (view, here, id) = (view.clone(), here.clone(), id.clone());
                            let (press, thread) = (press.clone(), thread.clone());
                            let confirm = confirm.clone();
                            alert
                                // Not the label, which an agent wrote.
                                .title(what)
                                .description(text.clone())
                                .confirm()
                                .ok_text(what)
                                .cancel_text("Cancel")
                                .on_ok(move |_, window, cx| {
                                    view.update(cx, |app, cx| {
                                        let yes = Some(confirm.clone());
                                        app.press_widget(
                                            &here, &id, &press, yes, &thread, window, cx,
                                        )
                                    });
                                    true
                                })
                        })
                    })
                }
            }
        });
    }

    /// An answer: nothing here takes the keyboard.
    fn widget_opens(&mut self, target: &str, window: &mut Window, cx: &mut Context<Self>) {
        let to: Value = serde_json::from_str(target).unwrap_or_default();
        let text = |name: &str| to[name].as_str().map(str::to_owned);
        if let Some(url) = text("web") {
            return cx.open_url(&url);
        }
        if let Some(id) = text("thread") {
            return self.open_thread(ThreadId(id), window, cx);
        }
        if let Some(path) = text("file") {
            let line = to["line"].as_u64().unwrap_or(1).saturating_sub(1);
            return self.bring_file_at(path, u32::try_from(line).unwrap_or(0), window, cx);
        }
        match text("tool").as_deref() {
            Some("changes") => self.show_tab(PanelTab::Diff, window, cx),
            Some("files") => self.show_tab(PanelTab::Files, window, cx),
            Some("scratchpad") => self.show_tab(PanelTab::Scratch, window, cx),
            Some("terminal") => {
                let front = self.term_at().map_or(0, |at| at.1);
                self.show_terminal(front, cx);
                if let Some(id) = self.selected.clone().filter(|_| front == 0) {
                    self.open_terminal(id, cx);
                }
            }
            _ => window.push_notification(Notification::error(form::UPDATE), cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use async_channel::{Receiver, unbounded};
    use bunshn_client::widgets::of_thread;
    use bunshn_protocol::{
        EphemeralEvent, MessageTo, PlanEntry, PlanStatus, Request, Response, ThreadId,
        ThreadStatus, Widget, WidgetPressed, Widgets,
    };
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use serde_json::{Value, json};

    use crate::BunshnApp;
    use crate::drawn::{main_window, project, working};
    use crate::net::{Cmd, NetEvent, Status};
    use crate::settings::PanelTab;

    fn t1() -> ThreadId {
        ThreadId("t1".into())
    }

    /// A server with these widgets, and what the app asks of it.
    struct Rig {
        app: Entity<BunshnApp>,
        sent: Receiver<Cmd>,
        list: Vec<Widget>,
        /// Others than `GetWidgets`, with their answers still to give.
        asked: Vec<Cmd>,
    }

    fn widget(id: &str, maker: Value, content: &str) -> Widget {
        let about = json!({"maker": maker, "folded": {"computer": false, "phone": true},
            "order": 1, "put": 0});
        Widget {
            id: id.into(),
            rev: 1,
            scope: of_thread(&t1()),
            place: "chat.side".into(),
            about: about.to_string(),
            content: content.into(),
        }
    }

    fn plan() -> Widget {
        let content = json!({"schema": 1, "title": {"text": "Plan"}, "fact": "1 of 2",
            "fact_always": true, "parts": [{"part": "steps", "rows": [
                {"title": "One", "state": "done"}, {"title": "Two", "state": "working"}]}]});
        let mut plan = widget("w1", json!({"kind": "bunshn"}), &content.to_string());
        plan.about = plan.about.replacen('{', r#"{"source":"plan","#, 1);
        plan
    }

    fn of_agent(content: &str) -> Widget {
        let maker = json!({"kind": "agent", "name": "Claude"});
        widget("w2", maker, content)
    }

    fn rig(
        cx: &mut TestAppContext,
        list: Vec<Widget>,
        before: impl FnOnce(&mut BunshnApp),
    ) -> (Rig, &'static mut VisualTestContext) {
        let (app, cx) = main_window(cx);
        let (cmds, sent) = unbounded();
        app.update_in(cx, |app, window, cx| {
            app.envs[0].cmds = cmds;
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env.clone(), project("p", "t1"));
            app.threads = vec![working(1)];
            app.threads[0].status = ThreadStatus::Idle;
            app.selected = Some(t1());
            app.settings.places.open(PanelTab::Context);
            before(app);
            app.apply(env, NetEvent::Status(Status::Connected), window, cx);
        });
        let mut rig = Rig {
            app,
            sent,
            list,
            asked: Vec::new(),
        };
        rig.serve(cx);
        (rig, cx)
    }

    impl Rig {
        fn hear(&mut self, cx: &mut VisualTestContext, ev: EphemeralEvent) {
            self.app.update_in(cx, |app, window, cx| {
                let env = app.envs[0].cfg.id.clone();
                app.apply(env, NetEvent::Ephemeral(ev), window, cx);
            });
            self.serve(cx);
        }

        fn shows(&mut self, cx: &mut VisualTestContext) {
            self.hear(cx, EphemeralEvent::ShowsWidgets { schema: 1 });
        }

        /// Gives the widgets to who asks for them; gives back how often that was.
        fn serve(&mut self, cx: &mut VisualTestContext) -> usize {
            let mut n = 0;
            cx.run_until_parked();
            while let Ok(cmd) = self.sent.try_recv() {
                if matches!(cmd.req, Request::GetWidgets { .. }) {
                    n += 1;
                    let all = Widgets {
                        list: self.list.clone(),
                        gone: Vec::new(),
                        more: false,
                    };
                    cmd.reply.try_send(Ok(Response::Widgets(all))).unwrap();
                } else {
                    self.asked.push(cmd);
                }
                cx.run_until_parked();
            }
            n
        }

        /// What the app asked for with `SetWidget`, and its answers.
        fn set(&mut self) -> Vec<(String, Value, Cmd)> {
            let all = std::mem::take(&mut self.asked).into_iter();
            all.filter_map(|cmd| match &cmd.req {
                Request::SetWidget { id, change } => {
                    Some((id.clone(), serde_json::from_str(change).unwrap(), cmd))
                }
                _ => {
                    std::mem::forget(cmd.reply);
                    None
                }
            })
            .collect()
        }

        /// The press that the app asked for.
        fn press(&mut self) -> (String, Option<String>, Cmd) {
            let mut all = std::mem::take(&mut self.asked).into_iter();
            all.find_map(|cmd| match &cmd.req {
                Request::PressWidget {
                    part,
                    confirm,
                    thread,
                    ..
                } => {
                    assert_eq!(*thread, Some(t1()));
                    Some((part.clone(), confirm.clone(), cmd))
                }
                _ => {
                    std::mem::forget(cmd.reply);
                    None
                }
            })
            .expect("a press")
        }

        fn click(&mut self, cx: &mut VisualTestContext, name: &'static str) {
            let at = cx.debug_bounds(name).expect(name).center();
            cx.simulate_click(at, Modifiers::default());
            self.serve(cx);
        }

        fn answer(&mut self, cx: &mut VisualTestContext, cmd: &Cmd, did: WidgetPressed) {
            let did = Response::WidgetPressed(did);
            cmd.reply.try_send(Ok(did)).unwrap();
            self.serve(cx);
        }
    }

    fn drawn(cx: &mut VisualTestContext, name: &'static str) -> bool {
        cx.debug_bounds(name).is_some()
    }

    fn own_plan(app: &mut BunshnApp) {
        let entry = |content: &str, status| PlanEntry {
            content: content.into(),
            status,
        };
        app.tl.plan = Some(vec![
            entry("One", PlanStatus::Completed),
            entry("Two", PlanStatus::InProgress),
        ]);
    }

    #[gpui_kit::test]
    fn a_server_without_widgets_leaves_the_card(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, vec![plan()], own_plan);
        assert!(drawn(cx, "progress") && !drawn(cx, "widget-w1-head"));
        assert_eq!(rig.serve(cx), 0, "it does not know the question");
        // The widget takes its place, with the same height and rows.
        let was = cx.debug_bounds("progress").unwrap();
        rig.shows(cx);
        assert!(!drawn(cx, "progress"));
        assert_eq!(cx.debug_bounds("widget-w1-head").unwrap(), was);
        // Without a connection it stays, and a server that has none any more gets the card.
        let status = |rig: &Rig, cx: &mut VisualTestContext, s| {
            rig.app.update_in(cx, |app, window, cx| {
                let env = app.envs[0].cfg.id.clone();
                app.apply(env, NetEvent::Status(s), window, cx);
            });
        };
        status(&rig, cx, Status::Disconnected("cable".into()));
        cx.run_until_parked();
        assert!(drawn(cx, "widget-w1-head"));
        status(&rig, cx, Status::Connected);
        rig.app.update(cx, |app, _| own_plan(app));
        assert_eq!(rig.serve(cx), 0);
        assert!(drawn(cx, "progress") && !drawn(cx, "widget-w1-head"));
    }

    #[gpui_kit::test]
    fn a_fold_shows_at_once_and_the_server_keeps_it(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, vec![plan()], |_| {});
        rig.shows(cx);
        assert!(drawn(cx, "widget-w1-parts.0.1"));
        rig.click(cx, "widget-w1-head");
        assert!(!drawn(cx, "widget-w1-parts.0.1"));
        let set = rig.set();
        let [(id, change, cmd)] = &set[..] else {
            panic!("one change")
        };
        assert_eq!(id, "w1");
        assert_eq!(*change, json!({"fold": true, "on": "computer"}));
        // Refused, it is open again.
        let refused = Err("no".to_owned());
        cmd.reply.try_send(refused).unwrap();
        cx.run_until_parked();
        assert!(drawn(cx, "widget-w1-parts.0.1"));
        // Another device folds it.
        let about = r#"{"maker":{"kind":"bunshn"},"folded":{"computer":true},"order":1}"#;
        rig.list[0].about = about.into();
        rig.list[0].rev = 2;
        rig.hear(
            cx,
            EphemeralEvent::WidgetChanged {
                scope: of_thread(&t1()),
                id: "w1".into(),
                rev: 2,
            },
        );
        assert!(!drawn(cx, "widget-w1-parts.0.1"));
    }

    #[gpui_kit::test]
    fn a_card_that_was_folded_stays_folded(cx: &mut TestAppContext) {
        let folded = |app: &mut BunshnApp| {
            app.settings.cards_flipped = vec!["usage".into(), "progress".into()];
        };
        let (mut rig, cx) = rig(cx, vec![plan()], folded);
        rig.shows(cx);
        assert!(drawn(cx, "widget-w1-head") && !drawn(cx, "widget-w1-parts.0.1"));
        let set = rig.set();
        assert_eq!(set.len(), 1);
        assert_eq!(set[0].1, json!({"fold": true, "on": "computer"}));
        let kept = |rig: &Rig, cx: &mut VisualTestContext| {
            let kept = |app: &mut BunshnApp| app.settings.cards_flipped.clone();
            rig.app.update(cx, |app, _| kept(app))
        };
        assert_eq!(kept(&rig, cx), ["usage", "progress"], "not told yet");
        set[0].2.reply.try_send(Ok(Response::Ok)).unwrap();
        cx.run_until_parked();
        assert_eq!(kept(&rig, cx).len(), 3, "this server has been told");
        rig.list[0].rev = 2;
        let (scope, id) = (of_thread(&t1()), "w1".into());
        rig.hear(cx, EphemeralEvent::WidgetChanged { scope, id, rev: 2 });
        assert!(rig.set().is_empty(), "once");
    }

    #[gpui_kit::test]
    fn a_later_content_shows_its_words_and_presses_only_what_is_known(cx: &mut TestAppContext) {
        let later = include_str!("../../bunshn-client/tests/widgets/later.json");
        let newer = include_str!("../../bunshn-client/tests/widgets/schema-2.json");
        let mut other = of_agent(newer);
        other.id = "w3".into();
        let (mut rig, cx) = rig(cx, vec![of_agent(later), other], |_| {});
        rig.shows(cx);
        // Words, a part without any, and a row's action that is not known.
        for name in [
            "widget-w2-parts.0",
            "widget-w2-parts.1",
            "widget-w2-parts.2:m",
            "widget-w2-parts.2:m!",
            "widget-w2-parts.3",
            "widget-w3-parts.0",
            "widget-w3-parts.1",
        ] {
            assert!(drawn(cx, name), "{name}");
        }
        for name in [
            "widget-w2-parts.2:m-press",
            "widget-w2-parts.3-press",
            "widget-w2-parts.4-press",
            "widget-w3-parts.1-press",
        ] {
            assert!(!drawn(cx, name), "{name}");
        }
        rig.click(cx, "widget-w2-parts.2:w-press");
        let (part, yes, cmd) = rig.press();
        assert_eq!((part.as_str(), yes), ("w", None));
        // The address is shown before it opens.
        let ask = WidgetPressed::Ask {
            text: "https://example.com/log".into(),
            confirm: "yes".into(),
        };
        rig.answer(cx, &cmd, ask);
        rig.app.update_in(cx, |_, window, cx| {
            assert!(window.has_active_dialog(cx));
            window.close_all_dialogs(cx);
        });
    }

    #[gpui_kit::test]
    fn a_message_waits_in_the_box_for_the_user(cx: &mut TestAppContext) {
        let content = json!({"schema": 1, "title": {"text": "Bugs"}, "parts": [
            {"part": "button", "id": "b", "label": "Look", "act": 4,
                "do": {"action": "message", "say": "Look into it"}},
            {"part": "button", "id": "c", "label": "Ship", "act": 5, "disabled": "A test fails",
                "do": {"action": "message", "say": "Ship it"}}]});
        let (mut rig, cx) = rig(cx, vec![of_agent(&content.to_string())], |_| {});
        rig.shows(cx);
        rig.click(cx, "widget-w2-parts.1-press");
        assert!(
            rig.asked
                .iter()
                .all(|c| !matches!(c.req, Request::PressWidget { .. }))
        );
        rig.click(cx, "widget-w2-parts.0-press");
        rig.click(cx, "widget-w2-parts.0-press");
        let (_, _, cmd) = rig.press();
        let put = WidgetPressed::Put {
            text: "From the widget: Look into it".into(),
            files: Vec::new(),
        };
        rig.answer(cx, &cmd, put);
        rig.app.update(cx, |app, cx| {
            let text = app.typed(&MessageTo::Thread(t1()), cx).text;
            assert_eq!(text, "From the widget: Look into it");
        });
        let sends = |r: &Request| {
            matches!(
                r,
                Request::SendPrompt { .. } | Request::SendWithFiles { .. }
            )
        };
        assert!(!rig.asked.iter().any(|c| sends(&c.req)));
    }
}
