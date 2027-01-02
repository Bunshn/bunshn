//! Widgets in the chat's side panel (`bunshn_client::widgets` reads them). The server says what they
//! hold; Plan and the pull request are among them. A server without them leaves the cards of
//! `context.rs` and `pull.rs`.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use bunshn_client::asks::QUIET;
use bunshn_client::widgets::{
    self as form, Board, Held, Kind, Line, Picks, Press, State, made_by, shown, took,
};
use bunshn_protocol::{
    EphemeralEvent, MessageTo, Request, Response, Thread, ThreadId, ThreadStatus, TurnId,
    WidgetPressed, WidgetScope, WidgetWay,
};
use gpui_kit::component::{
    Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    dialog::Dialog,
    menu::{DropdownMenu as _, PopupMenuItem},
    notification::Notification,
    switch::Switch,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde_json::{Value, json};

use crate::BunshnApp;
use crate::branchmenu::Act;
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
    /// By widget, what the user picked in it.
    picks: HashMap<At, Picks>,
    /// What the user picked in an input that acts at once: the revision, its id and the value. It
    /// shows until the server sends the next one, or the press fails.
    acted: HashMap<At, (u64, String, String)>,
    /// The presses under way: widget and part. One can wait for other work of its chat.
    pressed: HashSet<(At, String)>,
    /// The windows with an open question of a press, each with those that wait for it to close.
    questions: HashMap<WindowId, Vec<Question>>,
    /// A time on show will be counted again.
    counts: Cell<bool>,
}

type Go = Rc<dyn Fn(&WidgetWay, &mut Window, &mut App)>;

/// What the server asks about a press.
struct Question {
    widget: At,
    scope: WidgetScope,
    text: String,
    ways: Vec<WidgetWay>,
    go: Go,
    /// It had to wait for another.
    waited: bool,
}

/// Each of Bunshn's own sources, the card that was there before it, and whether that was folded
/// until the user unfolded it.
const CARDS: [(&str, &str, bool); 9] = [
    ("plan", "progress", false),
    ("pull-request", "pull", false),
    ("threads", "subs", false),
    ("context", "context", false),
    ("changes", "changes", false),
    ("stashed", "stashed", false),
    ("usage", "usage", true),
    ("tools", "tools", false),
    ("details", "details", true),
];

fn card_before(w: &Held) -> Option<(&'static str, bool)> {
    let card = CARDS.iter().find(|(source, ..)| w.is_own(source));
    card.map(|(_, card, folded)| (*card, *folded))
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

/// The buttons gathered so far, in a row.
fn button_row(buttons: &mut Vec<AnyElement>) -> Option<Div> {
    let all = std::mem::take(buttons);
    let row = || div().flex().flex_wrap().items_center().gap_x(px(8.));
    (!all.is_empty()).then(|| row().children(all))
}

/// What a pick in a choice or a switch is for.
#[derive(Clone)]
struct Pick {
    widget: At,
    id: String,
    /// It acts at once.
    press: Option<Press>,
    thread: ThreadId,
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
                app.move_folds(&env, cx);
                // Without a widget of it, the pull request is looked at from here.
                app.pull_sync(cx);
                app.widgets_news(news, cx);
            });
        })
        .detach();
    }

    /// Only the chat's panel shows them, and its button whether one wants a look.
    fn widgets_news(&mut self, news: bool, cx: &mut Context<Self>) {
        if !news {
            return;
        }
        if self.side_look() {
            cx.notify();
        } else if self.in_sight(PanelTab::Side) {
            self.draw_tool(PanelTab::Side, cx);
        }
    }

    /// The server of `t` has not all that the chat's panel shows: the cards from before take its
    /// place. Not while the widgets are on their way.
    pub(crate) fn old_cards(&self, t: &Thread) -> bool {
        let env = self.env_of_project(&t.project_id);
        let waits = self
            .widgets
            .boards
            .get(&env.cfg.id)
            .is_some_and(Board::waits);
        match self.widgets_of(t) {
            Some((_, all)) => !waits && !all.iter().any(|w| w.is_own("details")),
            None => true,
        }
    }

    /// The widget that took the place of `card` is on show and unfolded, as the user asks for it.
    pub(crate) fn unfold_widget(&mut self, card: &str, cx: &mut Context<Self>) {
        let all = self.selected_thread().and_then(|t| self.widgets_of(t));
        let Some((env, all)) = all else {
            return;
        };
        let its = |w: &&&Held| card_before(w).is_some_and(|(c, _)| c == card);
        let Some(w) = all.iter().find(its) else {
            return;
        };
        let (id, rev, hidden) = (w.id.clone(), w.rev, w.about.hidden);
        let folded = self.folded(&env, w);
        if hidden {
            self.set_widget(&env, &id, json!({"hide": false}), cx);
        }
        if folded {
            self.fold_widget(&env, &id, rev, false, cx);
        }
    }

    /// As the user left it, also while the server has not said so yet.
    fn folded(&self, env: &str, w: &Held) -> bool {
        let fold = self.widgets.folds.get(&at(env, &w.id));
        let fold = fold.filter(|(rev, _)| *rev == w.rev);
        fold.map_or(w.about.folded.0, |(_, fold)| *fold)
    }

    /// Whether the card was folded was kept here, before its server kept it. Each server is told
    /// once; the setting stays for those that have no widgets.
    fn move_folds(&mut self, env: &str, cx: &mut Context<Self>) {
        let all = self.widgets.boards.get(env).map(Board::all);
        let all = all.unwrap_or_default().into_iter();
        let own: Vec<_> = all
            .filter_map(|w| Some((card_before(w)?, w.id.clone(), w.rev)))
            .collect();
        for ((card, was), id, rev) in own {
            self.move_fold(env, card, !was, id, rev, cx);
        }
    }

    /// `fold`: what a flip of `card` from its default made it.
    fn move_fold(
        &mut self,
        env: &str,
        card: &str,
        fold: bool,
        id: String,
        rev: u64,
        cx: &mut Context<Self>,
    ) {
        let told = format!("{card}:{env}");
        let flipped = &self.settings.cards_flipped;
        if flipped.contains(&told) {
            return;
        }
        if !flipped.iter().any(|k| k == card) {
            self.settings.cards_flipped.push(told);
            return self.save_settings();
        }
        // Under way already.
        if self.widgets.folds.get(&at(env, &id)) != Some(&(rev, fold)) {
            self.fold_widget(env, &id, rev, fold, cx);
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
                } else if let Some(card) = app.card_of(&at).filter(|_| folds) {
                    // From now on its server knows better than the setting.
                    let told = format!("{card}:{}", at.0);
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

    fn held(&self, env: &str, id: &str) -> Option<&Held> {
        self.widgets.boards.get(env)?.get(id)
    }

    fn card_of(&self, (env, id): &At) -> Option<&'static str> {
        let card = self.held(env, id).and_then(card_before);
        card.map(|(card, _)| card)
    }

    /// Whether the server of `t` shows its pull request, and asks the host about it: also while that
    /// is not known yet.
    pub(crate) fn pull_is_widget(&self, t: &Thread) -> bool {
        let env = self.env_of_project(&t.project_id);
        let Some(board) = self.widgets.boards.get(&env.cfg.id) else {
            return false;
        };
        let known = board.knows(&form::of_thread(&t.id)) && !board.waits();
        board.shows() && (!known || board.all().iter().any(|w| w.is_pull()))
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
        let open = !self.folded(env, w);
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
                    let web = press.web.clone();
                    d.cursor_pointer()
                        .hover(|s| s.underline())
                        .on_click(cx.listener(move |app, _, window, cx| {
                            cx.stop_propagation();
                            app.press_widget(&env, &id, &press, None, &thread, window, cx);
                        }))
                        .when(!web.is_empty(), |d| d.tooltip(tip(web)))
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
                    .child(glyph(&w.view.icon, theme::glyph::MD, pal.muted_fg))
                    .child(title)
                    .children(state_mark(seen(w, w.view.state, t), false, &pal)),
            )
            .children(maker);
        let (here, id, rev) = (env.clone(), w.id.clone(), w.rev);
        let head = CardHead {
            id: key("head"),
            title: name.into_any_element(),
            // A heading of Bunshn's stays whole beside a long summary.
            cut: !own || w.is_pull(),
            summary: (!open || w.view.fact_always).then(|| w.view.fact.clone()),
            menu: Some(self.widget_menu(env, w, cx)),
            reveal: (card_before(w).and_then(|(card, _)| self.card_reveal(card)))
                .map(IntoElement::into_any_element),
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
            // Buttons after each other, with nothing to say beside them, share a row.
            let lone = |l: &Line| {
                let says = |p: &Press| !p.disabled.is_empty() || !p.warning.is_empty();
                l.kind == Kind::Button && !l.press.as_ref().is_some_and(says)
            };
            let mut buttons = Vec::new();
            for (line, open) in &lines[..first] {
                let row = self.widget_line(t, env, w, line, *open, counts, cx);
                if lone(line) {
                    buttons.push(row);
                    continue;
                }
                rows = rows.children(button_row(&mut buttons)).child(row);
            }
            let rows = rows.children(button_row(&mut buttons));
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
            let busy = (at(&env, &widget), press.part.clone());
            let busy = self.widgets.pressed.contains(&busy);
            // One press of Bunshn's own can take long, such as a push.
            let label = match busy && press.command {
                true => format!("{}\u{2026}", press.label),
                false => press.label.clone(),
            };
            // The next step of a pull request stands out; the others wait to be wanted.
            let main = press.command && w.is_pull() && line.kind == Kind::Button;
            let off = busy || !w.about.off.is_empty() || !press.disabled.is_empty();
            let does = press.clone();
            let name = format!("{id}-press");
            Button::new(SharedString::from(name.clone()))
                .debug_selector(move || name)
                .label(label)
                .when(!main, |b| b.outline())
                .when(main, |b| b.primary())
                .xsmall()
                .disabled(off)
                .when(!press.web.is_empty(), |b| b.tooltip(press.web.clone()))
                .when(line.kind == Kind::Button && !line.note.is_empty(), |b| {
                    b.tooltip(line.note.clone())
                })
                .on_click(cx.listener(move |app, _, window, cx| {
                    cx.stop_propagation();
                    app.press_widget(&env, &widget, &does, None, &thread, window, cx);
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
            Kind::Choice | Kind::Switch => self.widget_input(t, env, w, line, base, &pal, cx),
            Kind::Progress => {
                *counts |= line.until.is_some_and(|until| until > now_ms());
                let says = [
                    Some(line.note.clone()).filter(|n| !n.is_empty()),
                    took(None, line.until, now_ms()),
                ];
                let says: Vec<String> = says.into_iter().flatten().collect();
                let colour = match line.state {
                    State::Warning => pal.warning_fg,
                    State::Failed => pal.error_fg,
                    State::Skipped => pal.muted_fg,
                    _ => pal.primary,
                };
                let tick = line.mark.map(|mark| {
                    let tick = div().absolute().top_0().bottom_0().left(relative(mark));
                    tick.w(px(2.)).bg(pal.foreground)
                });
                let fill = div().h_full().rounded_full().bg(colour);
                base.flex()
                    .flex_col()
                    .gap(px(4.))
                    .py(px(5.))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(line.title.clone()),
                            )
                            .child(muted(says.join(" \u{b7} ")).flex_none()),
                    )
                    .child(
                        div()
                            .relative()
                            .h(px(6.))
                            .rounded_full()
                            .overflow_hidden()
                            .bg(pal.input)
                            .child(fill.w(relative(line.share)))
                            .children(tick),
                    )
                    .into_any_element()
            }
            Kind::Columns => {
                let bars = line.bars.iter().enumerate().map(|(n, bar)| {
                    let colour = match bar.state {
                        State::Failed => pal.error,
                        State::Warning => pal.warning_fg,
                        _ => pal.primary,
                    };
                    // A full-height slot for each, so that a low one still has a target to hover.
                    div()
                        .id(("bar", n))
                        .flex_1()
                        .max_w(px(16.))
                        .h_full()
                        .flex()
                        .items_end()
                        .rounded_t(px(3.))
                        .hover(|s| s.bg(pal.muted))
                        .tooltip(tip(bar.title.clone()))
                        .child(
                            div()
                                .w_full()
                                .h(relative(bar.share.max(0.04)))
                                .rounded_t(px(3.))
                                .bg(colour),
                        )
                });
                base.flex()
                    .flex_col()
                    .gap(px(4.))
                    .py(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap(px(4.))
                            .h(px(56.))
                            .border_b_1()
                            .border_color(pal.border)
                            .children(bars),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .text_size(px(theme::text::XS))
                            .text_color(pal.muted_fg)
                            .child(line.note.clone())
                            .child(line.value.clone()),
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
                                app.press_widget(&env, &widget, &press, None, &thread, window, cx);
                            }))
                    })
                    .into_any_element()
            }
        }
    }

    /// A choice or a switch. What is picked stays here until a press takes it, or is pressed at
    /// once.
    #[allow(clippy::too_many_arguments)]
    fn widget_input(
        &self,
        t: &Thread,
        env: &EnvId,
        w: &Held,
        line: &Line,
        base: Stateful<Div>,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let widget = at(env, &w.id);
        let mut picks = match line.press {
            Some(_) => Picks::new(),
            None => self.widgets.picks.get(&widget).cloned().unwrap_or_default(),
        };
        let acted = self.widgets.acted.get(&widget);
        if let Some((_, id, value)) = acted.filter(|(rev, ..)| *rev == w.rev) {
            picks.insert(id.clone(), value.clone());
        }
        let picked = line.picked(&picks);
        let off = line.press.as_ref().map_or("", |p| match &*p.disabled {
            "" => &*w.about.off,
            why => why,
        });
        let note = match (&*line.locked, off) {
            ("", "") => line.note.clone(),
            ("", why) | (why, _) => why.to_owned(),
        };
        let locked = !line.locked.is_empty() || !off.is_empty();
        let pick = Pick {
            widget: widget.clone(),
            id: line.id.clone(),
            press: line.press.clone(),
            thread: t.id.clone(),
        };
        let name = format!("widget-{}-{}-pick", widget.1, line.key);
        let app = cx.entity();
        let input = match line.kind {
            Kind::Choice => {
                let now = line.options.iter().find(|o| o.value == picked);
                let (options, picked) = (line.options.clone(), picked.to_owned());
                Button::new(SharedString::from(name.clone()))
                    .label(now.map(|o| o.label.clone()).unwrap_or_default())
                    .outline()
                    .xsmall()
                    .dropdown_caret(true)
                    .accessibility_label(line.title.clone())
                    .disabled(locked)
                    .dropdown_menu(move |menu, _, _| {
                        options.iter().fold(menu, |menu, o| {
                            let (app, pick) = (app.clone(), pick.clone());
                            let (value, label) = (o.value.clone(), o.label.clone());
                            let (says, note) = (label.clone(), o.note.clone());
                            let item = PopupMenuItem::element(move |_, cx| {
                                let pal = palette(cx);
                                div()
                                    .flex()
                                    .w_full()
                                    .gap(px(24.))
                                    .child(div().flex_1().child(says.clone()))
                                    .child(
                                        div()
                                            .text_size(px(theme::text::SM))
                                            .text_color(pal.muted_fg)
                                            .child(note.clone()),
                                    )
                            });
                            menu.item(
                                item.accessibility_label(label)
                                    .checked(o.value == picked)
                                    .on_click(move |_, window, cx| {
                                        let value = value.clone();
                                        app.update(cx, |app, cx| {
                                            app.pick_in_widget(&pick, value, window, cx)
                                        })
                                    }),
                            )
                        })
                    })
                    .into_any_element()
            }
            _ => Switch::new(SharedString::from(name.clone()))
                .small()
                .checked(picked == "true")
                .disabled(locked)
                .accessibility_label(line.title.clone())
                .on_click(move |on, window, cx| {
                    let value = on.to_string();
                    app.update(cx, |app, cx| app.pick_in_widget(&pick, value, window, cx))
                })
                .into_any_element(),
        };
        base.flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(line.title.clone()))
                    .when(!note.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(px(theme::text::SM))
                                .text_color(pal.muted_fg)
                                .child(note),
                        )
                    }),
            )
            .child(div().flex_none().debug_selector(move || name).child(input))
            .into_any_element()
    }

    fn pick_in_widget(
        &mut self,
        pick: &Pick,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Pick { widget, id, .. } = pick;
        if let Some(press) = &pick.press {
            let now = Picks::from([(id.clone(), value.clone())]);
            let Some(w) = self.held(&widget.0, &widget.1) else {
                return;
            };
            let (rev, values) = (w.rev, w.view.values(press, &now));
            if self.press_widget(
                &widget.0,
                &widget.1,
                press,
                Some((None, values)),
                &pick.thread,
                window,
                cx,
            ) {
                let acted = (rev, id.clone(), value);
                self.widgets.acted.insert(widget.clone(), acted);
            }
            return;
        }
        let picks = self.widgets.picks.entry(widget.clone()).or_default();
        picks.insert(id.clone(), value);
        cx.notify();
    }

    /// The server knows what the press does, and says what is left to do here. `with`: the user's
    /// answer to its question, if there was one, and what goes with the press. Gives whether it was
    /// asked for.
    #[allow(clippy::too_many_arguments)]
    fn press_widget(
        &mut self,
        env: &str,
        id: &str,
        press: &Press,
        with: Option<(Option<String>, String)>,
        thread: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let pressed = (at(env, id), press.part.clone());
        if self.widgets.pressed.contains(&pressed) || !self.env(env).is_some_and(|e| e.connected())
        {
            return false;
        }
        let none = Picks::new();
        let (confirm, values) = match with {
            Some(with) => with,
            None => {
                let picks = self.widgets.picks.get(&at(env, id)).unwrap_or(&none);
                let held = self.held(env, id);
                (
                    None,
                    held.map_or("{}".into(), |w| w.view.values(press, picks)),
                )
            }
        };
        let req = Request::PressWidget {
            id: id.to_owned(),
            part: press.part.clone(),
            act: press.act,
            values: values.clone(),
            confirm,
            thread: Some(thread.clone()),
        };
        let held = self.held(env, id);
        let scope = held.map_or_else(|| form::of_thread(thread), |w| w.scope.clone());
        self.widgets.pressed.insert(pressed.clone());
        cx.notify();
        let (here, id, press, thread) =
            (env.to_owned(), id.to_owned(), press.clone(), thread.clone());
        self.request_to(env, req, window, cx, move |app, reply, window, cx| {
            app.widgets.pressed.remove(&pressed);
            cx.notify();
            if press.command {
                // It can have changed the branch and the files, also where it failed.
                app.fetch_branch_list(false, cx);
                app.checkout_moved(&thread, window, cx);
            }
            if !matches!(
                reply,
                Some(Ok(Response::WidgetPressed(WidgetPressed::Done)))
            ) {
                app.widgets.acted.remove(&at(&here, &id));
            }
            let did = match reply {
                Some(Ok(Response::WidgetPressed(did))) => did,
                Some(Err(e)) => return crate::fault::failed(e, window, cx),
                other => return app.on_reply(other, cx),
            };
            let did = match did {
                WidgetPressed::Ask { text, confirm } => {
                    let label = press.asks().to_owned();
                    let ways = vec![WidgetWay { label, confirm }];
                    WidgetPressed::Choose { text, ways }
                }
                did => did,
            };
            match did {
                // Asked above.
                WidgetPressed::Ask { .. } => {}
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
                WidgetPressed::Choose { text, ways } if ways.is_empty() => {
                    window.push_notification(Notification::info(text), cx);
                    // What goes on from here is at the end of the chat.
                    if app.selected.as_ref() == Some(&thread) {
                        app.tl_list.set_follow_mode(FollowMode::Tail);
                    }
                }
                WidgetPressed::Choose { text, ways } => {
                    let view = cx.entity();
                    let widget = at(&here, &id);
                    let go = move |way: &WidgetWay, window: &mut Window, cx: &mut App| {
                        let yes = Some((Some(way.confirm.clone()), values.clone()));
                        view.update(cx, |app, cx| {
                            app.press_widget(&here, &id, &press, yes, &thread, window, cx);
                        });
                    };
                    let question = Question {
                        widget,
                        scope,
                        text,
                        ways,
                        go: Rc::new(go),
                        waited: false,
                    };
                    app.ask_ways(question, window, cx);
                }
            }
        });
        true
    }

    /// A question with one way to go on or more; the first is the nearest to hand. Enter presses the
    /// button that has the ring, and is no yes by itself, as it is in the alerts of gpui-kit.
    ///
    /// It never opens over another one, whose buttons are at the same place: it waits until that is
    /// closed, and then takes no press for a moment.
    fn ask_ways(&mut self, mut question: Question, window: &mut Window, cx: &mut Context<Self>) {
        let (asks, main) = (window.window_handle(), self.main);
        if let Some(waiting) = self.widgets.questions.get_mut(&asks.window_id()) {
            question.waited = true;
            return waiting.push(question);
        }
        self.widgets.questions.insert(asks.window_id(), Vec::new());
        let Question {
            text,
            ways,
            go,
            waited,
            ..
        } = question;
        // The dialog owns `open`, which goes with it, however it is closed.
        let (open, closed) = async_channel::bounded::<()>(1);
        cx.spawn(async move |this, cx| {
            let _ = closed.recv().await;
            // A tool's window can have closed with it.
            let there = cx.update(|cx| cx.windows().contains(&asks));
            let window = if there { asks } else { main };
            let _ = window.update(cx, |_, window, cx| {
                this.update(cx, |app, cx| {
                    let waiting = app.widgets.questions.remove(&asks.window_id());
                    // The first opens, and the others wait for it.
                    for question in waiting.unwrap_or_default() {
                        if !app.is_gone(&question) {
                            app.ask_ways(question, window, cx);
                        }
                    }
                })
            });
        })
        .detach();
        let until = waited.then(|| cx.background_executor().now() + QUIET);
        let quiet = move |cx: &App| until.is_some_and(|at| cx.background_executor().now() < at);
        if waited {
            cx.spawn_in(window, async move |_, cx| {
                cx.background_executor().timer(QUIET).await;
                cx.update(|window, _| window.refresh()).ok();
            })
            .detach();
        }
        let (title, rest) = match text.split_once('\n') {
            Some((first, rest)) => (first.trim_end_matches(':').to_owned(), rest.to_owned()),
            None => (text, String::new()),
        };
        let ask = move |d: Dialog, _: &mut Window, cx: &mut App| {
            let _ = &open;
            let off = quiet(cx);
            let buttons = ways.iter().enumerate().rev().map(|(n, way)| {
                let (go, does) = (go.clone(), way.clone());
                let b = Button::new(("way", n)).label(way.label.clone());
                let b = if n == 0 { b.primary() } else { b.outline() };
                b.disabled(off)
                    .debug_selector(move || format!("way-{n}"))
                    .on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        go(&does, window, cx)
                    })
            });
            let lines = rest.lines().map(|l| div().child(l.to_owned()));
            // Escape and Enter close it too.
            let d = d.on_cancel(move |_, _, cx| !quiet(cx));
            let d = d.on_ok(move |_, _, cx| !quiet(cx));
            d.title(title.clone()).w(px(560.)).child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .text_size(px(theme::text::MD))
                    .child(
                        // All of it can be read, however much a script may do.
                        div()
                            .id("way-text")
                            .max_h(px(360.))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .children(lines),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Button::new("way-none")
                                    .debug_selector(|| "way-none".into())
                                    .ghost()
                                    .disabled(off)
                                    .label("Cancel")
                                    .on_click(|_, window, cx| window.close_dialog(cx)),
                            )
                            .child(div().flex_1())
                            .children(buttons),
                    ),
            )
        };
        self.open_beside(window, cx, |window, cx| window.open_dialog(cx, ask));
    }

    /// Whether its widget is known to be no more. Those of a thread out of sight are not held.
    fn is_gone(&self, question: &Question) -> bool {
        let (env, id) = &question.widget;
        let board = self.widgets.boards.get(env);
        board.is_some_and(|b| b.knows(&question.scope) && b.get(id).is_none())
    }

    /// An answer: nothing here takes the keyboard.
    fn widget_opens(&mut self, target: &str, window: &mut Window, cx: &mut Context<Self>) {
        let to: Value = serde_json::from_str(target).unwrap_or_default();
        let text = |name: &str| to[name].as_str().map(str::to_owned);
        if let Some(url) = text("web") {
            return cx.open_url(&url);
        }
        if let Some(id) = text("thread") {
            let id = ThreadId(id);
            return self.open_sub(&id, window, cx);
        }
        if let Some(turn) = text("turn") {
            self.pick_diff_turn(Some(TurnId(turn)));
            return self.show_tab(PanelTab::Diff, window, cx);
        }
        if let Some(stash) = text("stash") {
            self.pick_stash(stash);
            self.show_tab(PanelTab::Diff, window, cx);
            return self.refresh_diff(cx);
        }
        if let Some(run) = text("run").and_then(|n| n.parse().ok()) {
            return self.show_terminal(run, cx);
        }
        if let (Some(call), Some(id)) = (text("helper"), self.selected.clone()) {
            return self.open_helper(id, call, window, cx);
        }
        if let Some(id) = text("note").and_then(|n| n.parse::<i64>().ok()) {
            let notes = &self.prefs.memory.of_thread;
            let note = notes.iter().find(|n| n.id == id);
            return self.open_memory(note.map(|n| (n.scope.clone(), id)), cx);
        }
        if let Some(path) = text("file") {
            let line = to["line"].as_u64().unwrap_or(1).saturating_sub(1);
            return self.bring_file_at(path, u32::try_from(line).unwrap_or(0), window, cx);
        }
        if let Some(log) = text("log") {
            let name = text("name").unwrap_or_default();
            return self.open_log(Some(log), name, text("page"), window, cx);
        }
        match text("tool").as_deref() {
            Some("commit") => {
                let then = (to["then"] == "update").then_some(Act::Update);
                if let Some(id) = self.selected.clone() {
                    self.commit_asked(id, then, window, cx);
                }
            }
            Some("git-settings") => {
                let env = self.current_env().cfg.id.clone();
                self.show_in_main(window, cx, |app, _, cx| app.open_computer(env, cx))
            }
            Some("changes") => self.show_tab(PanelTab::Diff, window, cx),
            Some("memory") => self.open_memory(None, cx),
            Some("automations") => self.open_automations(window, cx),
            Some("limits") => self.open_limit_lens(cx),
            Some("files") => self.show_tab(PanelTab::Files, window, cx),
            Some("scratchpad") => self.show_tab(PanelTab::Scratch, window, cx),
            Some("terminal") => {
                let front = self.term_at().map_or(0, |at| at.1);
                self.show_terminal(front, cx);
                if let Some(id) = self.selected.clone().filter(|_| front == 0) {
                    self.open_terminal(id, cx);
                }
            }
            _ => crate::fault::failed(form::UPDATE, window, cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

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
            app.threads = vec![working(1)].into();
            app.threads[0].status = ThreadStatus::Idle;
            app.selected = Some(t1());
            app.settings.places.open(PanelTab::Side);
            app.settings.side_open = true;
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

    /// The widget of a pull request that can be merged.
    fn pull() -> Widget {
        let head = json!({"head": "aa", "base": "main"});
        let content = json!({"schema": 1, "title": {"text": "Retry #7"}, "fact": "1 check",
            "icon": "git-pull-request", "parts": [
            {"part": "choice", "id": "how", "label": "How to merge", "value": "Squash", "options": [
                {"value": "Squash", "label": "Squash and merge"},
                {"value": "Merge", "label": "Merge commit"}]},
            {"part": "switch", "id": "branch", "label": "Then delete the branch", "value": true},
            {"part": "switch", "id": "worktree", "label": "Then remove the worktree",
                "value": false, "disabled": "it has none"},
            {"part": "button", "id": "next", "label": "Merge", "act": 5,
                "takes": ["how", "branch", "worktree"], "must": ["takes"],
                "do": {"action": "command", "name": "merge", "with": head, "must": ["name"]}},
            {"part": "list", "rows": [{"id": "log", "title": "unit", "act": 6, "label": "Log",
                "state": "failed", "do": {"action": "open", "log": "11"}}]}]});
        let mut pull = widget("w3", json!({"kind": "bunshn"}), &content.to_string());
        pull.about = pull.about.replacen('{', r#"{"source":"pull-request","#, 1);
        pull
    }

    fn with_pull(app: &mut BunshnApp) {
        app.threads[0].pr = Some(bunshn_protocol::PrInfo {
            url: "https://host/7".into(),
            number: Some(7),
            state: bunshn_protocol::PrState::Open,
            checks: None,
        });
    }

    fn looks(rig: &mut Rig) -> usize {
        let all = std::mem::take(&mut rig.asked);
        let n = all
            .iter()
            .filter(|c| matches!(c.req, Request::GetPullRequest { .. }))
            .count();
        all.into_iter().for_each(|c| std::mem::forget(c.reply));
        n
    }

    #[gpui_kit::test]
    fn the_pull_request_is_a_widget_where_the_server_has_one(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, vec![], |app| {
            with_pull(app);
            app.settings.cards_flipped = vec!["pull".into()];
        });
        // An older server: the card, and the app asks.
        assert!(drawn(cx, "pull") && looks(&mut rig) == 1);
        // One that has widgets, but none of this.
        rig.shows(cx);
        assert!(drawn(cx, "pull"));
        looks(&mut rig);
        rig.list = vec![pull()];
        let (scope, id) = (of_thread(&t1()), "w3".into());
        rig.hear(cx, EphemeralEvent::WidgetChanged { scope, id, rev: 1 });
        assert!(!drawn(cx, "pull") && drawn(cx, "widget-w3-head"));
        // It was folded here, which its server keeps now.
        assert!(!drawn(cx, "widget-w3-parts.0"));
        let set = rig.set();
        assert_eq!(set.len(), 1);
        assert_eq!(set[0].1, json!({"fold": true, "on": "computer"}));
        // The server looks at the host: this app does not.
        rig.app.update(cx, |app, cx| {
            app.threads[0].pr.as_mut().unwrap().checks = Some(Default::default());
            app.pull_sync(cx);
            app.pull_pushed(cx);
        });
        rig.serve(cx);
        assert_eq!(looks(&mut rig), 0);
        // One that the user hid does not bring the card back.
        rig.list[0].rev = 2;
        rig.list[0].about = rig.list[0].about.replacen('{', r#"{"hidden":true,"#, 1);
        let (scope, id) = (of_thread(&t1()), "w3".into());
        rig.hear(cx, EphemeralEvent::WidgetChanged { scope, id, rev: 2 });
        assert!(!drawn(cx, "pull") && !drawn(cx, "widget-w3-head"));
    }

    /// A pick in "w3" that waits for its button.
    fn plain(env: &str, id: &str) -> super::Pick {
        super::Pick {
            widget: super::at(env, "w3"),
            id: id.into(),
            press: None,
            thread: t1(),
        }
    }

    fn pressed_with(cmd: &Cmd) -> Value {
        let Request::PressWidget { values, .. } = &cmd.req else {
            panic!("a press")
        };
        serde_json::from_str(values).unwrap()
    }

    /// The yes goes with what stood there when it was asked.
    #[gpui_kit::test]
    fn what_is_picked_goes_with_the_press_and_its_yes(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, vec![pull()], with_pull);
        rig.shows(cx);
        rig.click(cx, "widget-w3-parts.1-pick");
        rig.click(cx, "widget-w3-parts.2-pick");
        rig.click(cx, "widget-w3-parts.3-press");
        let (part, yes, cmd) = rig.press();
        assert_eq!((&*part, yes), ("next", None));
        let first = json!({"how": "Squash", "branch": false, "worktree": false});
        assert_eq!(pressed_with(&cmd), first);
        let ask = WidgetPressed::Ask {
            text: "Merge #7 into main?\nSquash and merge, at commit aa.".into(),
            confirm: "y".into(),
        };
        rig.answer(cx, &cmd, ask);
        assert!(
            rig.asked
                .iter()
                .all(|c| !matches!(c.req, Request::PressWidget { .. }))
        );
        rig.app.update_in(cx, |app, window, cx| {
            assert!(window.has_active_dialog(cx));
            let env = app.envs[0].cfg.id.clone();
            app.pick_in_widget(&plain(&env, "how"), "Merge".into(), window, cx);
        });
        // Nothing is merged by a key that was meant for something else.
        cx.simulate_keystrokes("enter");
        rig.serve(cx);
        assert!(
            rig.asked
                .iter()
                .all(|c| !matches!(c.req, Request::PressWidget { .. }))
        );
        rig.click(cx, "widget-w3-parts.3-press");
        let (_, _, cmd) = rig.press();
        let first = pressed_with(&cmd);
        let ask = WidgetPressed::Ask {
            text: "Merge #7 into main?\nMerge commit, at commit aa.".into(),
            confirm: "y".into(),
        };
        rig.answer(cx, &cmd, ask);
        rig.app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.pick_in_widget(&plain(&env, "branch"), "true".into(), window, cx);
        });
        rig.click(cx, "way-0");
        let (_, yes, cmd) = rig.press();
        assert_eq!(yes.as_deref(), Some("y"));
        assert_eq!(pressed_with(&cmd), first);
        rig.answer(cx, &cmd, WidgetPressed::Done);
        // The next press has what is picked now.
        rig.click(cx, "widget-w3-parts.3-press");
        let (_, yes, cmd) = rig.press();
        assert_eq!(yes, None);
        assert_eq!(pressed_with(&cmd)["how"], "Merge");
        // Two ways on, each with its own word.
        let way = |label: &str, confirm: &str| bunshn_protocol::WidgetWay {
            label: label.into(),
            confirm: confirm.into(),
        };
        let choose = WidgetPressed::Choose {
            text: "1 changed file is in the way:\na.txt".into(),
            ways: vec![way("Stash and update", "s"), way("Commit\u{2026}", "c")],
        };
        rig.answer(cx, &cmd, choose);
        rig.click(cx, "way-1");
        let (_, yes, cmd) = rig.press();
        assert_eq!(yes.as_deref(), Some("c"));
        let commit = json!({"tool": "commit", "then": "update"}).to_string();
        rig.answer(cx, &cmd, WidgetPressed::Open { target: commit });
        // A log opens in its tab.
        rig.app
            .update_in(cx, |_, window, cx| window.close_all_dialogs(cx));
        cx.run_until_parked();
        rig.click(cx, "widget-w3-parts.4:log-press");
        let (part, _, cmd) = rig.press();
        assert_eq!(part, "log");
        let target = json!({"log": "11", "name": "unit"}).to_string();
        rig.answer(cx, &cmd, WidgetPressed::Open { target });
        assert!(
            rig.asked
                .iter()
                .any(|c| matches!(&c.req, Request::GetCheckLog { log, .. } if log == "11"))
        );
    }

    /// Both buttons of a widget are pressed, and the second press's question is open when the first
    /// one's comes.
    fn two_questions(cx: &mut TestAppContext) -> (Rig, &'static mut VisualTestContext) {
        let content = json!({"schema": 1, "title": {"text": "Retry #7"}, "parts": [
            {"part": "button", "id": "update", "label": "Update", "act": 4,
                "do": {"action": "message", "say": "Update"}},
            {"part": "button", "id": "merge", "label": "Merge", "act": 5,
                "do": {"action": "message", "say": "Merge"}}]});
        let (mut rig, cx) = rig(cx, vec![of_agent(&content.to_string())], |_| {});
        rig.shows(cx);
        rig.click(cx, "widget-w2-parts.0-press");
        let (_, _, update) = rig.press();
        rig.click(cx, "widget-w2-parts.1-press");
        let (_, _, merge) = rig.press();
        let ask = WidgetPressed::Ask {
            text: "Merge #7 into main?".into(),
            confirm: "m".into(),
        };
        rig.answer(cx, &merge, ask);
        let way = |label: &str, confirm: &str| bunshn_protocol::WidgetWay {
            label: label.into(),
            confirm: confirm.into(),
        };
        let choose = WidgetPressed::Choose {
            text: "1 changed file is in the way:\na.txt".into(),
            ways: vec![way("Stash and update", "s"), way("Commit\u{2026}", "c")],
        };
        rig.answer(cx, &update, choose);
        (rig, cx)
    }

    fn pressed_nothing(rig: &Rig) -> bool {
        let press = |c: &Cmd| matches!(c.req, Request::PressWidget { .. });
        !rig.asked.iter().any(press)
    }

    /// A closed question fades first, which takes time and a frame.
    fn pass(cx: &mut VisualTestContext, time: Duration) {
        cx.run_until_parked();
        cx.executor().advance_clock(time);
        cx.run_until_parked();
    }

    fn faded(cx: &mut VisualTestContext) {
        pass(cx, Duration::from_millis(400));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }

    fn asks(cx: &mut VisualTestContext) -> bool {
        cx.run_until_parked();
        cx.update(|window, cx| window.has_active_dialog(cx))
    }

    /// A click meant for "Merge" must not land on "Stash and update".
    #[gpui_kit::test]
    fn a_question_of_a_press_waits_until_the_open_one_is_closed(cx: &mut TestAppContext) {
        let (mut rig, cx) = two_questions(cx);
        assert!(!drawn(cx, "way-1"), "only the question that was open");
        rig.click(cx, "way-0");
        let (part, yes, merge) = rig.press();
        assert_eq!((&*part, yes.as_deref()), ("merge", Some("m")));
        faded(cx);
        // Now the other, and a second click at the same place is not for it.
        assert!(asks(cx) && drawn(cx, "way-1"));
        rig.click(cx, "way-0");
        rig.click(cx, "way-none");
        for key in ["escape", "enter"] {
            cx.simulate_keystrokes(key);
            assert!(asks(cx) && pressed_nothing(&rig), "{key}");
        }
        // A later question waits as well.
        let ask = WidgetPressed::Ask {
            text: "Merge without the checks?".into(),
            confirm: "n".into(),
        };
        rig.answer(cx, &merge, ask);
        pass(cx, bunshn_client::asks::QUIET);
        rig.click(cx, "way-0");
        let (part, yes, _update) = rig.press();
        assert_eq!((&*part, yes.as_deref()), ("update", Some("s")));
        faded(cx);
        assert!(asks(cx) && !drawn(cx, "way-1"));
        pass(cx, bunshn_client::asks::QUIET);
        rig.click(cx, "way-none");
        assert!(!asks(cx) && pressed_nothing(&rig));
    }

    /// However the open question goes, the other comes, unless its widget is gone.
    #[gpui_kit::test]
    fn a_question_that_waits_comes_unless_its_widget_is_gone(cx: &mut TestAppContext) {
        for gone in [false, true] {
            let (mut rig, cx) = two_questions(cx);
            if gone {
                rig.list.clear();
                let (scope, id) = (of_thread(&t1()), "w2".into());
                rig.hear(cx, EphemeralEvent::WidgetGone { scope, id });
            }
            cx.update(|window, cx| window.close_all_dialogs(cx));
            faded(cx);
            assert_eq!(asks(cx), !gone);
            assert_eq!(drawn(cx, "way-1"), !gone);
        }
    }

    /// It is not gone when only another thread is open.
    #[gpui_kit::test]
    fn a_question_that_waits_comes_also_beside_another_thread(cx: &mut TestAppContext) {
        let (rig, cx) = two_questions(cx);
        rig.app.update(cx, |app, cx| {
            app.selected = None;
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.close_all_dialogs(cx));
        faded(cx);
        assert!(asks(cx) && drawn(cx, "way-1"));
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

    fn own(id: &str, source: &str, folded: bool, parts: Value) -> Widget {
        let content = json!({"schema": 1, "title": {"text": source}, "parts": parts});
        let mut w = widget(id, json!({"kind": "bunshn"}), &content.to_string());
        w.about = json!({"maker": {"kind": "bunshn"}, "source": source, "order": 1, "put": 0,
            "folded": {"computer": folded, "phone": true}})
        .to_string();
        w
    }

    #[gpui_kit::test]
    fn a_dot_says_what_wants_a_look_until_it_was_on_show(cx: &mut TestAppContext) {
        let failed =
            |title: &str| json!([{"part": "list", "rows": [{"title": title, "state": "failed"}]}]);
        let full = json!([{"part": "progress", "title": "Full", "value": 90, "state": "failed"}]);
        let list = vec![own("w5", "context", false, full)];
        let hidden = |app: &mut BunshnApp| app.settings.side_open = false;
        let (mut rig, cx) = rig(cx, list, hidden);
        rig.shows(cx);
        assert!(!drawn(cx, "side-dot"), "the message box shows that");
        let news = |rig: &mut Rig, cx: &mut VisualTestContext, rev, title: &str| {
            let mut w = own("w6", "threads", false, failed(title));
            w.rev = rev;
            rig.list.truncate(1);
            rig.list.push(w);
            let (scope, id) = (of_thread(&t1()), "w6".into());
            rig.hear(cx, EphemeralEvent::WidgetChanged { scope, id, rev });
        };
        news(&mut rig, cx, 1, "Docs");
        assert!(drawn(cx, "side-dot") && !drawn(cx, "widget-w6-head"));
        rig.click(cx, "toggle-side");
        assert!(!drawn(cx, "side-dot") && drawn(cx, "widget-w6-head"));
        rig.click(cx, "toggle-side");
        // The same in a new content is no news, another one is.
        news(&mut rig, cx, 2, "Docs");
        assert!(!drawn(cx, "side-dot"));
        news(&mut rig, cx, 3, "Tests");
        assert!(drawn(cx, "side-dot"));
    }

    /// The cards from before had their folds here, also the two that began folded; and the marks
    /// beside the message box unfold theirs.
    #[gpui_kit::test]
    fn all_cards_are_widgets_and_keep_their_folds(cx: &mut TestAppContext) {
        let list = || {
            let text = json!([{"part": "text", "text": "a"}]);
            vec![
                own("w5", "context", false, text.clone()),
                own("w6", "usage", true, text.clone()),
                own("w7", "details", true, text),
            ]
        };
        let flipped = |app: &mut BunshnApp| {
            app.settings.cards_flipped = vec!["context".into(), "usage".into()];
        };
        let (mut rig, cx) = rig(cx, list(), flipped);
        assert!(drawn(cx, "details"), "an older server");
        rig.shows(cx);
        assert!(!drawn(cx, "details") && drawn(cx, "widget-w7-head"));
        let folds = |rig: &mut Rig| -> Vec<(String, Value)> {
            let all = rig.set().into_iter();
            all.map(|(id, change, _)| (id, change["fold"].clone()))
                .collect()
        };
        let want = [
            ("w5".to_owned(), json!(true)),
            ("w6".to_owned(), json!(false)),
        ];
        assert_eq!(folds(&mut rig), want);
        assert!(drawn(cx, "widget-w6-parts.0") && !drawn(cx, "widget-w5-parts.0"));
        rig.app
            .update_in(cx, |app, window, cx| app.open_card("context", window, cx));
        rig.serve(cx);
        assert!(drawn(cx, "widget-w5-parts.0"));
    }

    #[gpui_kit::test]
    fn a_switch_that_acts_shows_at_once_and_goes_back_if_refused(cx: &mut TestAppContext) {
        let parts = json!([{"part": "switch", "id": "auto", "label": "Go on", "value": false,
            "act": 3, "must": ["do"], "do": {"action": "command", "name": "auto-continue"}}]);
        let (mut rig, cx) = rig(cx, vec![own("w5", "details", false, parts)], |_| {});
        rig.shows(cx);
        let on = |rig: &Rig, cx: &mut VisualTestContext| {
            rig.app
                .read_with(cx, |app, _| !app.widgets.acted.is_empty())
        };
        rig.click(cx, "widget-w5-parts.0-pick");
        let (part, _, cmd) = rig.press();
        assert_eq!(
            (&*part, pressed_with(&cmd)),
            ("auto", json!({"auto": true}))
        );
        assert!(on(&rig, cx));
        cmd.reply.try_send(Err("no".into())).unwrap();
        rig.serve(cx);
        assert!(!on(&rig, cx));
    }
}
