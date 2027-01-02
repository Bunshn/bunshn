//! Widgets (`bunshn_client::widgets` reads them): Plan over the message box, the others in the
//! sheet of the work. Of a server without them Plan is drawn here, from the thread's own.

use std::collections::{HashMap, HashSet};

use bunshn_client::unsent::{all, both};
use bunshn_client::widgets::{self as form, Bar, Board, Held, Kind, Line, Picks, Press, View};
use bunshn_protocol::{
    EphemeralEvent, MessageTo, PlanEntry, PlanStatus, Request, ThreadId, ThreadStatus, Unsent,
    WidgetPressed,
};
use serde_json::{Value, json};

use crate::model::State;
use crate::places::Spot;
use crate::{Core, CoreError, Inner, Pending, Reply, Response, failed, lock, now_ms};

/// Lines of an open widget, until the user asks for the rest: each is drawn, on screen or not.
const FIRST: usize = 100;
/// Among the turned groups: the user asked for the rest.
const ALL: &str = "*";

#[derive(Default)]
pub struct Widgets {
    board: Board,
    /// By widget, the groups that the user folded or unfolded.
    turned: HashMap<String, HashSet<String>>,
    /// A fold that the computer has not sent back yet, and the revision it was made on.
    folds: HashMap<String, (u64, bool)>,
    /// Plan is open here, where the computer does not keep that.
    plan_open: bool,
    /// By widget, what the user picked and did not press with yet.
    picks: HashMap<String, Picks>,
    /// The values that the computer asked about, by the `confirm` of its question: a yes goes with
    /// these, whatever is picked by then.
    asked: HashMap<String, String>,
    /// By widget and part, what a choice or a switch was pressed with at once, and the revision
    /// that it was pressed on: it is drawn until the computer sends another one.
    at_once: HashMap<(String, String), (u64, String)>,
}

/// A widget, ready to be drawn.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Widget {
    /// "" for a plan that is no widget on the computer.
    pub id: String,
    pub title: String,
    pub state: WidgetMark,
    pub press: Option<WidgetPress>,
    /// One of Lucide's, such as "list-checks".
    pub icon: String,
    /// The key fact, "" if there is none now: one that only stands in for the lines is left out
    /// while they show.
    pub fact: String,
    /// What is in hand, for while it is folded.
    pub now: String,
    /// "made by Claude, 2h ago"; "" for Bunshn's own.
    pub by: String,
    pub open: bool,
    pub hidden: bool,
    /// Why its buttons do nothing now.
    pub off: String,
    /// Bunshn's own of all that works below the chat: it takes the place of the app's own list.
    pub work: bool,
    /// None while it is folded.
    pub lines: Vec<WidgetLine>,
    /// Lines that `turn_widget` with "*" shows too.
    pub more: u32,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum WidgetMark {
    Nothing,
    Current,
    Working,
    Done,
    Skipped,
    Warning,
    Failed,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum LineIs {
    Text,
    /// `title` is the name, `note` the value.
    Fact,
    Row,
    Step,
    Notice,
    Group,
    Button,
    /// One of `options`, for `pick_widget`.
    Choice,
    /// `value` is "true" or "false", for `pick_widget`.
    Switch,
    /// A bar: `share` of it, with a tick at `mark`. `note` says it in words.
    Progress,
    /// `bars` beside each other. `note` stands below the first, `value` below the last.
    Columns,
    /// Something this app cannot do; `title` says so.
    Update,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct WidgetLine {
    pub kind: LineIs,
    pub depth: u32,
    /// For `turn_widget`.
    pub key: String,
    pub title: String,
    /// With its time: "SHOP-91 · 4m".
    pub note: String,
    pub state: WidgetMark,
    pub press: Option<WidgetPress>,
    /// Of a group.
    pub open: bool,
    /// The rest is of a choice or a switch: its id, and what it stands at.
    pub id: String,
    pub value: String,
    pub options: Vec<WidgetOption>,
    /// Why it cannot be changed.
    pub locked: String,
    /// Of a bar, from 0 to 1.
    pub share: f32,
    pub mark: Option<f32>,
    pub bars: Vec<WidgetBar>,
}

/// A column: `share` of the height that there is.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct WidgetBar {
    pub title: String,
    pub share: f32,
    pub state: WidgetMark,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct WidgetOption {
    pub value: String,
    pub label: String,
    pub note: String,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct WidgetPress {
    pub part: String,
    pub act: u64,
    /// "" for a row that is pressed as a whole.
    pub label: String,
    pub warning: String,
    /// Why it cannot be pressed now.
    pub disabled: String,
    /// Over what is asked before it: never a label that an agent wrote.
    pub asks: String,
}

/// A way to go on after a press.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct WidgetWay {
    pub label: String,
    pub confirm: String,
}

/// What is left to do for the app after a press.
#[derive(uniffi::Enum, Debug, Clone, PartialEq)]
pub enum WidgetDid {
    Done,
    /// A message is in the box of the chat now, for the user to send.
    Written,
    /// Ask the user, and press again with `confirm`.
    Ask {
        text: String,
        confirm: String,
    },
    /// The same with several ways, maybe none: then it only says why it could not be done.
    Choose {
        text: String,
        ways: Vec<WidgetWay>,
    },
    /// The end of a check's log.
    Log {
        name: String,
        text: String,
    },
    /// Where what is changed is committed.
    Commit,
    Place {
        spot: Spot,
    },
    Changes,
    Commands,
    Scratchpad,
    Thread {
        id: String,
    },
    Web {
        url: String,
    },
    /// A helper of this chat, by its call. `opens`: there are steps of it to open.
    Helper {
        id: String,
        opens: bool,
    },
    /// The notes of a project, at one of them if `note` says so.
    Memory {
        project: String,
        note: Option<i64>,
    },
    Automations,
}

impl From<form::State> for WidgetMark {
    fn from(s: form::State) -> Self {
        match s {
            form::State::None => Self::Nothing,
            form::State::Current => Self::Current,
            form::State::Working => Self::Working,
            form::State::Done => Self::Done,
            form::State::Skipped => Self::Skipped,
            form::State::Warning => Self::Warning,
            form::State::Failed => Self::Failed,
        }
    }
}

impl From<&Press> for WidgetPress {
    fn from(p: &Press) -> Self {
        Self {
            part: p.part.clone(),
            act: p.act,
            label: p.label.clone(),
            warning: p.warning.clone(),
            disabled: p.disabled.clone(),
            asks: if p.command { &*p.label } else { "Open" }.to_owned(),
        }
    }
}

fn line(l: &Line, open: bool, picks: &Picks, now: i64) -> WidgetLine {
    let time = form::took(l.since, l.until, now);
    let note = Some(l.note.clone()).filter(|n| !n.is_empty());
    let note: Vec<String> = note.into_iter().chain(time).collect();
    WidgetLine {
        kind: match l.kind {
            Kind::Text => LineIs::Text,
            Kind::Fact => LineIs::Fact,
            Kind::Row => LineIs::Row,
            Kind::Step => LineIs::Step,
            Kind::Notice => LineIs::Notice,
            Kind::Group => LineIs::Group,
            Kind::Button => LineIs::Button,
            Kind::Choice => LineIs::Choice,
            Kind::Switch => LineIs::Switch,
            Kind::Progress => LineIs::Progress,
            Kind::Columns => LineIs::Columns,
            Kind::Update => LineIs::Update,
        },
        depth: l.depth.into(),
        key: l.key.clone(),
        title: l.title.clone(),
        note: note.join(" \u{b7} "),
        state: l.state.into(),
        press: l.press.as_ref().map(WidgetPress::from),
        open,
        id: l.id.clone(),
        value: l.picked(picks).to_owned(),
        options: l.options.iter().map(WidgetOption::from).collect(),
        locked: l.locked.clone(),
        share: l.share,
        mark: l.mark,
        bars: l.bars.iter().map(WidgetBar::from).collect(),
    }
}

impl From<&Bar> for WidgetBar {
    fn from(b: &Bar) -> Self {
        Self {
            title: b.title.clone(),
            share: b.share,
            state: b.state.into(),
        }
    }
}

impl From<&form::Opt> for WidgetOption {
    fn from(o: &form::Opt) -> Self {
        Self {
            value: o.value.clone(),
            label: o.label.clone(),
            note: o.note.clone(),
        }
    }
}

fn widget(
    id: &str,
    v: &View,
    open: bool,
    turned: Option<&HashSet<String>>,
    picks: Option<&Picks>,
) -> Widget {
    let (none, unpicked) = (HashSet::new(), Picks::new());
    let turned = turned.unwrap_or(&none);
    let picks = picks.unwrap_or(&unpicked);
    let mut lines = form::shown(&v.lines, turned);
    let first = match (open, turned.contains(ALL)) {
        (false, _) => 0,
        (true, true) => lines.len(),
        (true, false) => lines.len().min(FIRST),
    };
    let more = if open { lines.len() - first } else { 0 };
    lines.truncate(first);
    let fact = if open && !v.fact_always { "" } else { &v.fact };
    Widget {
        id: id.to_owned(),
        title: v.title.clone(),
        state: v.state.into(),
        press: v.press.as_ref().map(WidgetPress::from),
        icon: v.icon.clone(),
        fact: fact.to_owned(),
        now: if open { String::new() } else { v.now.clone() },
        by: String::new(),
        open,
        hidden: false,
        off: String::new(),
        work: false,
        lines: lines
            .iter()
            .map(|(l, o)| line(l, *o, picks, now_ms()))
            .collect(),
        more: more as u32,
    }
}

/// As the computer makes it, for one that does not.
fn own_plan(plan: &[PlanEntry], open: bool, turned: Option<&HashSet<String>>) -> Option<Widget> {
    let state = |s| match s {
        PlanStatus::Completed => "done",
        PlanStatus::InProgress => "current",
        PlanStatus::Pending => "none",
    };
    let is = |s: PlanStatus| plan.iter().find(move |e| e.status == s);
    let now = is(PlanStatus::InProgress).or_else(|| is(PlanStatus::Pending))?;
    let done = plan.iter().filter(|e| e.status == PlanStatus::Completed);
    let rows = plan
        .iter()
        .map(|e| json!({"title": e.content, "state": state(e.status)}));
    let content = json!({
        "schema": 1,
        "title": {"text": "Plan"},
        "icon": "list-checks",
        "fact": format!("{} of {}", done.count(), plan.len()),
        "fact_always": true,
        "now": now.content,
        "parts": [{"part": "steps", "rows": rows.collect::<Vec<_>>()}],
    });
    let view = form::read(&content.to_string());
    Some(widget("", &view, open, turned, None))
}

impl State {
    fn drawn(&self, w: &Held) -> Widget {
        let of = &self.widgets;
        let fold = of.folds.get(&w.id).filter(|(rev, _)| *rev == w.rev);
        let open = !fold.map_or(w.about.folded.1, |(_, fold)| *fold);
        let (turned, picks) = (of.turned.get(&w.id), of.shown_picks(&w.id));
        let mut drawn = widget(&w.id, &w.view, open, turned, Some(&picks));
        // What an agent said is at work does not turn for ever: only while the open chat works.
        let works = self
            .open_thread()
            .is_some_and(|t| t.status == ThreadStatus::Working);
        if w.about.source.is_empty() && !works {
            let marks = drawn.lines.iter_mut().map(|l| &mut l.state);
            for mark in marks.chain([&mut drawn.state]) {
                if *mark == WidgetMark::Working {
                    *mark = WidgetMark::Current;
                }
            }
        }
        Widget {
            by: form::made_by(&w.about, now_ms()).unwrap_or_default(),
            hidden: w.about.hidden,
            off: w.about.off.clone(),
            work: w.about.maker.is_empty() && w.about.source == "threads",
            ..drawn
        }
    }
}

impl Inner {
    /// Whether what is held is what the computer says of the open thread, or last said.
    fn has_widgets(&self) -> bool {
        let board = &self.state.widgets.board;
        let known = |t: &bunshn_protocol::Thread| board.knows(&form::of_thread(&t.id));
        (board.shows() || !self.online()) && self.state.open_thread().is_some_and(known)
    }

    /// Plan, while something of it is left.
    pub fn plan(&self) -> Option<Widget> {
        if !self.has_widgets() {
            let plan = self.state.log()?.open_plan();
            // The answer is on its way: the user may have hidden it.
            if self.state.widgets.board.waits() {
                return None;
            }
            let of = &self.state.widgets;
            return own_plan(plan, of.plan_open, of.turned.get(""));
        }
        let all = self.state.widgets.board.all();
        let w = all.into_iter().find(|w| w.is_plan())?;
        if w.view.finished || w.about.hidden {
            return None;
        }
        let mut plan = self.state.drawn(w);
        // The line above it turns already.
        for l in &mut plan.lines {
            if l.state == WidgetMark::Working {
                l.state = WidgetMark::Current;
            }
        }
        Some(plan)
    }

    /// Look at the widgets of the open chat, and at no others.
    pub fn see_widgets(&mut self) {
        let scopes = self.state.open_thread().map_or(Vec::new(), |t| {
            vec![form::of_thread(&t.id), form::of_project(&t.project_id)]
        });
        let ask = self.state.widgets.board.look(scopes);
        self.ask_widgets(ask);
    }

    fn ask_widgets(&mut self, ask: Option<Request>) {
        if let Some(req) = ask {
            self.request(req, Pending::Widgets);
        }
    }

    /// The app goes off the screen, or comes back.
    pub fn widgets_seen(&mut self, on: bool) {
        let board = &mut self.state.widgets.board;
        if on {
            let ask = board.resume();
            self.ask_widgets(ask);
        } else if let Some(req) = board.pause() {
            self.request(req, Pending::Other);
        }
    }

    /// Whether what is on the screen can have changed; `None` if it is not about widgets.
    pub fn widget_event(&mut self, e: &EphemeralEvent) -> Option<bool> {
        if !matches!(
            e,
            EphemeralEvent::ShowsWidgets { .. }
                | EphemeralEvent::WidgetChanged { .. }
                | EphemeralEvent::WidgetGone { .. }
        ) {
            return None;
        }
        let (news, ask) = self.state.widgets.board.heard(e);
        self.ask_widgets(ask);
        Some(news)
    }

    pub fn came_widgets(&mut self, reply: Reply) {
        let answer = match reply {
            Ok(Response::Widgets(w)) => Some(w),
            _ => None,
        };
        let (_, ask) = self.state.widgets.board.answered(answer);
        self.ask_widgets(ask);
    }

    /// The computer's word on a change of the widget `id`.
    pub fn widget_set(&mut self, id: &str, reply: Reply) {
        if let Err(e) = reply {
            self.state.widgets.folds.remove(id);
            self.error = e.message;
        }
    }
}

impl Widgets {
    /// What goes with a press of this part.
    fn values(&self, id: &str, part: &str, act: u64) -> String {
        let picks = self.shown_picks(id);
        let view = self.board.get(id).map(|w| &w.view);
        let its = view.and_then(|v| {
            let all = v.lines.iter().filter_map(|l| l.press.as_ref());
            let press = all
                .chain(&v.press)
                .find(|p| p.part == part && p.act == act)?;
            Some(v.values(press, &picks))
        });
        its.unwrap_or_else(|| "{}".into())
    }

    /// What the choices and switches of a widget are drawn with, over its content.
    fn shown_picks(&self, id: &str) -> Picks {
        let rev = self.board.get(id).map(|w| w.rev);
        let mut picks = self.picks.get(id).cloned().unwrap_or_default();
        for ((widget, part), (on, value)) in &self.at_once {
            if widget == id && Some(*on) == rev {
                picks.insert(part.clone(), value.clone());
            }
        }
        picks
    }

    /// A press of a choice or a switch that has a `do` takes what was just picked.
    fn press_at_once(&mut self, id: &str, part: &str, act: u64) {
        let Some(w) = self.board.get(id) else {
            return;
        };
        let its = w.view.lines.iter().any(|l| {
            matches!(l.kind, Kind::Choice | Kind::Switch)
                && (l.press.as_ref()).is_some_and(|p| p.part == part && p.act == act)
        });
        let rev = w.rev;
        let picked = its.then(|| self.picks.get_mut(id)?.remove(part));
        if let Some(value) = picked.flatten() {
            let key = (id.to_owned(), part.to_owned());
            self.at_once.insert(key, (rev, value));
        }
    }

    pub fn offline(&mut self) {
        self.board.lost();
    }
}

#[uniffi::export]
impl Core {
    /// Those of the open chat but Plan, hidden ones too, in their order.
    pub fn widgets(&self) -> Vec<Widget> {
        let me = lock(&self.inner);
        if !me.has_widgets() {
            return Vec::new();
        }
        let all = me.state.widgets.board.all().into_iter();
        // A hidden Plan is brought back from here too.
        let all = all.filter(|w| !w.is_plan() || w.about.hidden);
        all.map(|w| me.state.drawn(w)).collect()
    }

    /// Fold a widget, or open it. The computer keeps it, for phones.
    pub fn fold_widget(&self, id: String, fold: bool) {
        let mut me = lock(&self.inner);
        if id.is_empty() {
            me.state.widgets.plan_open = !fold;
        } else {
            let rev = me.state.widgets.board.get(&id).map_or(0, |w| w.rev);
            me.state.widgets.folds.insert(id.clone(), (rev, fold));
            let change = json!({"fold": fold, "on": "phone"});
            set(&mut me, id, &change);
        }
        drop(me);
        self.listener.changed();
    }

    pub fn hide_widget(&self, id: String, hide: bool) {
        set(&mut lock(&self.inner), id, &json!({"hide": hide}));
    }

    /// Only one that an agent made.
    pub fn remove_widget(&self, id: String) {
        set(&mut lock(&self.inner), id, &json!({"remove": true}));
    }

    /// Fold or unfold a group by its key, on this phone; "*" shows all lines.
    pub fn turn_widget(&self, id: String, key: String) {
        let mut me = lock(&self.inner);
        let turned = me.state.widgets.turned.entry(id).or_default();
        if !turned.remove(&key) {
            turned.insert(key);
        }
        drop(me);
        self.listener.changed();
    }

    /// Set a choice or a switch of a widget, on this phone; it goes with the next press.
    pub fn pick_widget(&self, id: String, part: String, value: String) {
        let mut me = lock(&self.inner);
        let picks = me.state.widgets.picks.entry(id).or_default();
        picks.insert(part, value);
        drop(me);
        self.listener.changed();
    }

    /// Press a part of a widget in the chat `thread_id`. `confirm` is the one of `WidgetDid::Ask` or
    /// of a way of `WidgetDid::Choose`.
    pub async fn press_widget(
        &self,
        thread_id: String,
        id: String,
        part: String,
        act: u64,
        confirm: Option<String>,
    ) -> Result<WidgetDid, CoreError> {
        let key = (id.clone(), part.clone());
        let did = self.send_press(thread_id, id, part, act, confirm).await;
        // It did not go through: a choice or a switch is as its content has it again.
        if !matches!(did, Ok(WidgetDid::Done)) {
            let gone = lock(&self.inner).state.widgets.at_once.remove(&key);
            if gone.is_some() {
                self.listener.changed();
            }
        }
        did
    }
}

impl Core {
    async fn send_press(
        &self,
        thread_id: String,
        id: String,
        part: String,
        act: u64,
        confirm: Option<String>,
    ) -> Result<WidgetDid, CoreError> {
        let thread = ThreadId(thread_id);
        let (on, values) = {
            let mut me = lock(&self.inner);
            let of = &mut me.state.widgets;
            let said = confirm.as_ref().and_then(|c| of.asked.get(c).cloned());
            // One question at a time is on the screen.
            of.asked.clear();
            of.press_at_once(&id, &part, act);
            let values = said.unwrap_or_else(|| of.values(&id, &part, act));
            (me.computer.clone(), values)
        };
        let req = Request::PressWidget {
            id,
            part,
            act,
            values: values.clone(),
            confirm,
            thread: Some(thread.clone()),
        };
        let Response::WidgetPressed(did) = self.ask_of(Some(&on), req).await? else {
            return Err(failed("Unexpected answer"));
        };
        let (text, files) = match did {
            WidgetPressed::Done => return Ok(WidgetDid::Done),
            WidgetPressed::Ask { text, confirm } => {
                let asked = &mut lock(&self.inner).state.widgets.asked;
                asked.insert(confirm.clone(), values);
                return Ok(WidgetDid::Ask { text, confirm });
            }
            WidgetPressed::Choose { text, ways } => {
                let asked = &mut lock(&self.inner).state.widgets.asked;
                let ways = ways.into_iter().map(|w| {
                    asked.insert(w.confirm.clone(), values.clone());
                    WidgetWay {
                        label: w.label,
                        confirm: w.confirm,
                    }
                });
                let ways = ways.collect();
                return Ok(WidgetDid::Choose { text, ways });
            }
            WidgetPressed::Open { target: to } => {
                let log: Value = serde_json::from_str(&to).unwrap_or_default();
                if log["log"].is_string() {
                    return self.check_log(&on, thread, &log).await;
                }
                return lock(&self.inner).target(&thread, &to);
            }
            WidgetPressed::Put { text, files } => (text, files),
        };
        let mut me = lock(&self.inner);
        if me.computer != on || me.state.thread(&thread).is_none() {
            return Err(failed("That thread is not there any more"));
        }
        let now = me.state.typed(&MessageTo::Thread(thread));
        me.state.put(Unsent {
            text: both(&now.text, &text),
            files: all(&now.files, &files),
            ..now
        });
        me.save();
        drop(me);
        self.listener.changed();
        Ok(WidgetDid::Written)
    }
}

impl Inner {
    /// The screen of the phone that `json` names, as a press in the chat `thread` asks for it.
    fn target(&self, thread: &ThreadId, json: &str) -> Result<WidgetDid, CoreError> {
        let to: Value = serde_json::from_str(json).unwrap_or_default();
        let text = |name: &str| to[name].as_str().map(str::to_owned);
        let place = |spot| Ok(WidgetDid::Place { spot });
        if let Some(url) = text("web") {
            return Ok(WidgetDid::Web { url });
        }
        if let Some(id) = text("thread") {
            return Ok(WidgetDid::Thread { id });
        }
        if let Some(path) = text("file") {
            let line = to["line"].as_u64().and_then(|n| u32::try_from(n).ok());
            return place(Spot::File { path, line });
        }
        if let Some(turn_id) = text("turn") {
            let turns = self.state.logs.get(thread).map(|log| &log.turns[..]);
            let at = turns.and_then(|t| t.iter().position(|t| t.turn_id.0 == turn_id));
            let title = at.map_or_else(|| "Changes".into(), |i| format!("Turn {}", i + 1));
            return place(Spot::Change {
                turn_id,
                title,
                path: None,
            });
        }
        if let Some(run) = text("run").and_then(|n| n.parse().ok()) {
            return place(Spot::Command { run });
        }
        if let Some(id) = text("helper") {
            let opens = self.state.helpers.opens(thread, &id);
            return Ok(WidgetDid::Helper { id, opens });
        }
        let memory = |note| match self.state.thread(thread) {
            Some(t) => Ok(WidgetDid::Memory {
                project: t.project_id.0.clone(),
                note,
            }),
            None => Err(failed("That thread is not there any more")),
        };
        if let Some(note) = text("note").and_then(|n| n.parse().ok()) {
            return memory(Some(note));
        }
        if to["stash"].is_string() {
            return Err(failed("What a stash holds is on your computer only"));
        }
        match text("tool").as_deref() {
            Some("changes") => Ok(WidgetDid::Changes),
            Some("commit") => Ok(WidgetDid::Commit),
            Some("git-settings") => Err(failed(
                "These settings are on your computer only: open Settings there, and Git on its page",
            )),
            Some("terminal") => Ok(WidgetDid::Commands),
            Some("scratchpad") => Ok(WidgetDid::Scratchpad),
            Some("memory") => memory(None),
            Some("automations") => Ok(WidgetDid::Automations),
            Some("limits") => Err(failed(
                "The limits of all accounts are on your computer only",
            )),
            Some("files") => Err(failed("The files open on your computer only")),
            _ => Err(failed(form::UPDATE)),
        }
    }
}

impl Core {
    /// The log that `of` names; its page where the host gives none.
    async fn check_log(
        &self,
        on: &str,
        thread_id: ThreadId,
        of: &Value,
    ) -> Result<WidgetDid, CoreError> {
        let text = |name: &str| of[name].as_str().unwrap_or_default().to_owned();
        let log = text("log");
        let req = Request::GetCheckLog { thread_id, log };
        match self.ask_of(Some(on), req).await? {
            Response::CheckLog(Some(end)) => Ok(WidgetDid::Log {
                name: text("name"),
                text: end,
            }),
            _ if form::is_web(&text("page")) => Ok(WidgetDid::Web { url: text("page") }),
            _ => Err(failed("The host gives no log of this check")),
        }
    }
}

fn set(me: &mut Inner, id: String, change: &Value) {
    let req = Request::SetWidget {
        id: id.clone(),
        change: change.to_string(),
    };
    me.request(req, Pending::SetWidget(id));
}

#[cfg(test)]
mod tests;
