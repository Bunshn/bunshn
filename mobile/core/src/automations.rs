//! The automations of the computer in use: prompts that it sends by itself, by its own clock or when
//! something happens in a thread. Those that something sets off are made on the desktop.

use bunshn_client::choices::{harness_name, mode_label};
use bunshn_protocol::{
    Automation, AutomationTarget, MessageTo, PermissionMode, Project, ProjectId, Provider, Request,
    Response, RunState, Thread, ThreadId, Trigger,
};

use crate::model::State;
use crate::setup::Pick;
use crate::watch::start;
use crate::{Core, CoreError, Link, failed, lock, now_ms};

const MINUTE: i64 = 60_000;
/// Minutes.
const DAY: i64 = 24 * 60;
/// Every day of the week.
const WEEK: u8 = 0x7f;
/// The shortest and the longest interval, in minutes.
const SHORTEST: u32 = 5;
const LONGEST: u32 = 366 * 24 * 60;
/// Characters of a name that is made from the text.
const NAME: usize = 60;
/// Threads to choose from at once: a search finds the others.
const PICKS: usize = 200;

/// One of the list.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct AutoRow {
    pub id: String,
    pub project: String,
    pub name: String,
    /// "Weekdays at 08:00 · next Monday"
    pub when: String,
    /// Why the last run failed, "" if it did not.
    pub error: String,
    pub on: bool,
    /// The title of the thread it works inside, "" if it starts threads of its own. Settling
    /// that thread deletes it.
    pub thread: String,
    /// "at 09:00 · 2 packages updated", "" before the first run.
    pub last: String,
    pub result: Option<AutoResult>,
    /// When it last ran: a new value says to ask for the runs again.
    pub ran: i64,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoResult {
    Working,
    Well,
    Asks,
    Failed,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct AutoRun {
    pub said: String,
    pub when: String,
    pub result: AutoResult,
    /// The thread to open, "" if there is none any more.
    pub thread: String,
}

/// One that is looked at.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct AutoInfo {
    pub row: AutoRow,
    pub text: String,
    /// Where the text goes.
    pub place: String,
    /// `Core::automation_form` has it.
    pub editable: bool,
    /// Newest first.
    pub runs: Vec<AutoRun>,
    /// A run that ended well settles itself; `None`: nothing to choose here.
    pub settles: Option<bool>,
}

/// What the form of an automation says.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct AutoForm {
    /// Of a new one, the id it gets: saved again after a lost answer, it is still one.
    pub id: String,
    pub is_new: bool,
    pub text: String,
    pub when: AutoWhen,
    pub target: AutoWhere,
}

#[derive(uniffi::Enum, Debug, Clone, PartialEq)]
pub enum AutoWhen {
    /// `minute` of the day by the computer's clock; bit 0 of `days` is Monday.
    Daily {
        minute: u16,
        days: u8,
    },
    Every {
        minutes: u32,
    },
}

#[derive(uniffi::Enum, Debug, Clone, PartialEq)]
pub enum AutoWhere {
    /// A new thread of a project, each time.
    New { project: String },
    /// Always the same thread.
    Same { thread: String },
    /// A new sub-thread, each time. Not made here, only kept.
    Under { thread: String },
}

/// What a form says about itself.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct AutoSays {
    /// The project or the thread it is for, "" if that is gone.
    pub place: String,
    /// "09:00" where the phone is, "" if its clock agrees with the computer's or that is not known.
    pub here: String,
    /// "Same agent and permissions as shop"
    pub like: String,
    /// "Claude Code · Default"
    pub agent: String,
    /// It never waits for the user.
    pub alone: bool,
    /// Why it cannot be saved yet, "" if it can.
    pub wrong: String,
}

/// The local time of an instant, on a clock that is `offset` minutes ahead of UTC: the day since
/// 1970, and the minute of it.
fn local(ms: i64, offset: i32) -> (i64, i64) {
    let minutes = ms.div_euclid(MINUTE) + i64::from(offset);
    (minutes.div_euclid(DAY), minutes.rem_euclid(DAY))
}

fn clock(minute: i64) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

/// The first of 1970 was a Thursday.
fn weekday(day: i64) -> usize {
    (day + 3).rem_euclid(7) as usize
}

const DAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

fn days_text(days: u8) -> String {
    let on: Vec<_> = (0..7).filter(|d| days & (1 << d) != 0).collect();
    match (days & WEEK, &on[..]) {
        (0 | WEEK, _) => "Daily".to_owned(),
        (0x1f, _) => "Weekdays".to_owned(),
        (0x60, _) => "Weekends".to_owned(),
        (_, [one]) => format!("{}s", DAYS[*one]),
        _ => on
            .iter()
            .map(|d| &DAYS[*d][..3])
            .collect::<Vec<_>>()
            .join(", "),
    }
}

/// "3 days", "20 minutes": in the largest unit that fits.
fn span(minutes: i64) -> String {
    let (n, unit) = match minutes {
        m if m % DAY == 0 => (m / DAY, "day"),
        m if m % 60 == 0 => (m / 60, "hour"),
        m => (m, "minute"),
    };
    let s = if n == 1 { "" } else { "s" };
    format!("{n} {unit}{s}")
}

fn every(minutes: u32) -> String {
    let span = span(minutes.into());
    format!("Every {}", span.strip_prefix("1 ").unwrap_or(&span))
}

/// When something is next, of what is so many minutes apart.
fn in_a_while(next: i64, now: i64) -> String {
    // To the nearest, as the clocks of the two may be some seconds apart.
    let minutes = next.saturating_sub(now).max(0).saturating_add(MINUTE / 2) / MINUTE;
    let round = match minutes {
        0 => return "now".to_owned(),
        m if m >= 2 * DAY => (m + DAY / 2) / DAY * DAY,
        m if m >= 120 => (m + 30) / 60 * 60,
        m => m,
    };
    format!("in {}", span(round))
}

/// The day of something at a time of day, `now` by the same clock.
fn on_day(next: (i64, i64), now: (i64, i64)) -> String {
    // Before the morning it is still the night of the day before.
    let night = |(day, minute): (i64, i64)| match minute {
        ..300 => Some(day - 1),
        1200.. => Some(day),
        _ => None,
    };
    if night(next).is_some_and(|n| n == night(now).unwrap_or(now.0)) {
        return "tonight".to_owned();
    }
    match next.0 - now.0 {
        ..=0 => "today".to_owned(),
        1 => "tomorrow".to_owned(),
        _ => DAYS[weekday(next.0)].to_owned(),
    }
}

/// "at 16:40", "on Wed 21:00" by the phone's clock.
pub fn at(at: i64, now: i64, phone: &dyn Fn(i64) -> i32) -> String {
    let (day, minute) = local(at, phone(at));
    match day == local(now, phone(now)).0 {
        true => format!("at {}", clock(minute)),
        false => format!("on {} {}", &DAYS[weekday(day)][..3], clock(minute)),
    }
}

/// A name for what the user did not name: how the text starts.
fn named(text: &str) -> String {
    let line = text.trim().lines().next().unwrap_or_default();
    // Not the point of a number or of a file name.
    let ends = |(i, c): &(usize, char)| {
        ".!?:;,".contains(*c) && line[i + 1..].chars().next().is_none_or(char::is_whitespace)
    };
    let end = line.char_indices().find(ends).map(|(i, _)| i);
    let line = end.map_or(line, |i| &line[..i]).trim();
    let Some((cut, _)) = line.char_indices().nth(NAME) else {
        return if line.is_empty() {
            start(text.trim(), NAME)
        } else {
            line.to_owned()
        };
    };
    let cut = line[..cut].rfind(' ').unwrap_or(cut);
    format!("{}…", &line[..cut])
}

impl State {
    /// By how many minutes the computer's clock is ahead of UTC, if that shows: it says when a daily
    /// automation is next, which is at a known time of its day.
    fn clock_offset(&self) -> Option<i32> {
        self.automations.iter().find_map(|a| {
            let Trigger::Daily { minute, .. } = a.trigger else {
                return None;
            };
            let (_, utc) = local(a.next_run?, 0);
            // From -11:59 to 12:00. Further east it is the right time of the wrong day.
            let off = (i64::from(minute) - utc).rem_euclid(DAY);
            Some(if off > DAY / 2 { off - DAY } else { off } as i32)
        })
    }

    fn quoted(&self, id: &ThreadId) -> String {
        let t = self.thread(id);
        t.map_or("a deleted thread".to_owned(), |t| format!("“{}”", t.title))
    }

    fn project(&self, id: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.id.0 == id)
    }

    fn trigger_text(&self, t: &Trigger) -> String {
        let of = |id: &ThreadId, children: bool| {
            let below = if children { " or a sub-thread" } else { "" };
            format!("{}{below}", self.quoted(id))
        };
        match t {
            Trigger::Every { minutes } => every(*minutes),
            Trigger::Daily { minute, days } => {
                format!("{} at {}", days_text(*days), clock(i64::from(*minute)))
            }
            Trigger::TurnEnded {
                source,
                children,
                ok,
            } => {
                let how = match ok {
                    Some(true) => "ends well",
                    Some(false) => "fails",
                    None => "ends",
                };
                format!("When a turn of {} {how}", of(source, *children))
            }
            Trigger::NeedsApproval { source, children } => {
                format!("When {} needs you", of(source, *children))
            }
        }
    }

    /// `minute` of the computer's day by the phone's clock, if that is another time. `phone` says
    /// how far that is ahead of UTC at an instant.
    fn here(&self, minute: u16, at: i64, phone: &dyn Fn(i64) -> i32) -> Option<String> {
        let off = phone(at) - self.clock_offset()?;
        let here = (i64::from(minute) + i64::from(off)).rem_euclid(DAY);
        (here != i64::from(minute)).then(|| clock(here))
    }

    fn auto_row(&self, a: &Automation, now: i64, phone: &dyn Fn(i64) -> i32) -> AutoRow {
        let mut when = self.trigger_text(&a.trigger);
        if let Trigger::Daily { minute, .. } = a.trigger
            && let Some(here) = self.here(minute, a.next_run.unwrap_or(now), phone)
        {
            when += &format!(" ({here} here)");
        }
        let next = a.next_run.filter(|_| a.enabled);
        if let Some(next) = next {
            let next = match a.trigger {
                Trigger::Daily { .. } => {
                    let off = self.clock_offset().unwrap_or_else(|| phone(next));
                    on_day(local(next, off), local(now, off))
                }
                _ => in_a_while(next, now),
            };
            when += &format!(" · next {next}");
        }
        let project = self.project(&a.project_id.0);
        let thread = match &a.target {
            AutomationTarget::Thread(id) | AutomationTarget::NewChild(id) => {
                self.thread(id).map_or(String::new(), |t| t.title.clone())
            }
            AutomationTarget::NewThread => String::new(),
        };
        let last = self.runs_of(a, now, phone).into_iter().next();
        AutoRow {
            thread,
            result: last.as_ref().map(|r| r.result),
            last: last.map_or(String::new(), |r| format!("{} · {}", r.when, r.said)),
            ran: a.last_run.unwrap_or(0),
            id: a.id.clone(),
            project: project.map_or(String::new(), |p| p.name.clone()),
            name: a.name.clone(),
            when,
            error: match &a.last_error {
                Some(e) => format!("Last run failed: {}", start(e, 300)),
                None => String::new(),
            },
            on: a.enabled,
        }
    }

    fn runs_of(&self, a: &Automation, now: i64, phone: &dyn Fn(i64) -> i32) -> Vec<AutoRun> {
        let Some(log) = self.auto_logs.get(&a.id) else {
            return Vec::new();
        };
        let run = |r: &bunshn_protocol::AutomationRun| {
            let (result, otherwise) = match r.state {
                RunState::Working => (AutoResult::Working, "Working"),
                RunState::Well => (AutoResult::Well, "No reply"),
                RunState::Asks => (AutoResult::Asks, "Needs you"),
                RunState::Failed => (AutoResult::Failed, "Failed"),
            };
            let said = match r.said.is_empty() || r.state == RunState::Working {
                true => otherwise.to_owned(),
                false => start(&r.said, 200),
            };
            let there = r.thread_id.as_ref().filter(|t| self.thread(t).is_some());
            AutoRun {
                said,
                when: at(r.at, now, phone),
                result,
                thread: there.map_or(String::new(), |t| t.0.clone()),
            }
        };
        log.runs.iter().map(run).collect()
    }

    /// The automations that settling `id` deletes.
    fn ends_with(&self, id: &ThreadId) -> Vec<Automation> {
        let parent = |t: &ThreadId| self.thread(t).and_then(|t| t.parent_id.clone());
        // A computer may say anything, also a circle.
        let below = |t: &ThreadId| {
            let up = std::iter::successors(Some(t.clone()), parent);
            up.take(16).any(|t| &t == id)
        };
        let ends = |a: &&Automation| match &a.target {
            AutomationTarget::Thread(t) | AutomationTarget::NewChild(t) => below(t),
            AutomationTarget::NewThread => false,
        };
        self.automations.iter().filter(ends).cloned().collect()
    }

    /// By project, in the order of the projects, the oldest first.
    fn auto_rows(&self, now: i64, phone: &dyn Fn(i64) -> i32) -> Vec<AutoRow> {
        let mut all: Vec<_> = self.automations.iter().collect();
        let place = |a: &&Automation| self.projects.iter().position(|p| p.id == a.project_id);
        all.sort_by_key(|a| place(a).unwrap_or(usize::MAX));
        all.into_iter()
            .map(|a| self.auto_row(a, now, phone))
            .collect()
    }

    fn automation(&self, id: &str) -> Option<&Automation> {
        self.automations.iter().find(|a| a.id == id)
    }

    fn auto_place(&self, t: &AutomationTarget, project: &ProjectId) -> String {
        match t {
            AutomationTarget::Thread(id) => format!("Goes to {}", self.quoted(id)),
            AutomationTarget::NewChild(id) => {
                format!("Starts a sub-thread of {}", self.quoted(id))
            }
            AutomationTarget::NewThread => match self.project(&project.0) {
                Some(p) if p.main_thread().is_some() => {
                    format!("Starts a new thread in {}", p.name)
                }
                _ => "Starts a new thread".to_owned(),
            },
        }
    }

    /// A form with `text`, filled in as far as possible: for the project of the newest thread.
    fn new_form(&self, text: String) -> Option<AutoForm> {
        Some(AutoForm {
            id: bunshn_client::random_hex(16).unwrap_or_default(),
            is_new: true,
            text,
            when: AutoWhen::Daily {
                minute: 8 * 60,
                days: 0x1f,
            },
            target: AutoWhere::New {
                project: self.project_for_new(None)?.id.0.clone(),
            },
        })
    }

    fn auto_form(&self, id: &str) -> Option<AutoForm> {
        let a = self.automation(id)?;
        Some(AutoForm {
            id: a.id.clone(),
            is_new: false,
            text: a.prompt.clone(),
            when: match a.trigger {
                Trigger::Every { minutes } => AutoWhen::Every { minutes },
                Trigger::Daily { minute, days } => AutoWhen::Daily {
                    minute,
                    days: if days & WEEK == 0 { WEEK } else { days & WEEK },
                },
                _ => return None,
            },
            target: match &a.target {
                AutomationTarget::Thread(id) => AutoWhere::Same {
                    thread: id.0.clone(),
                },
                AutomationTarget::NewChild(id) => AutoWhere::Under {
                    thread: id.0.clone(),
                },
                AutomationTarget::NewThread => AutoWhere::New {
                    project: a.project_id.0.clone(),
                },
            },
        })
    }

    /// The thread whose agent and permissions a form's text gets.
    fn like(&self, to: &AutoWhere) -> Option<&Thread> {
        match to {
            AutoWhere::New { project } => self.thread(self.project(project)?.main_thread()?),
            AutoWhere::Same { thread } | AutoWhere::Under { thread } => {
                self.thread(&ThreadId(thread.clone()))
            }
        }
    }

    fn auto_says(&self, form: &AutoForm, now: i64, phone: &dyn Fn(i64) -> i32) -> AutoSays {
        let (place, as_name) = match &form.target {
            AutoWhere::New { project } => match self.project(project) {
                Some(p) => (p.name.clone(), p.main_thread().map(|_| p.name.clone())),
                None => (String::new(), None),
            },
            AutoWhere::Same { .. } | AutoWhere::Under { .. } => {
                let title = self.like(&form.target).map(|t| t.title.clone());
                (title.clone().unwrap_or_default(), title)
            }
        };
        let like = self.like(&form.target);
        let to = like.map(|t| MessageTo::Thread(t.id.clone()));
        let runs = to.and_then(|to| self.runs_with(&to));
        let agent = match &runs {
            Some(s) => format!(
                "{} · {}",
                harness_name(s.provider),
                mode_label(s.permission_mode)
            ),
            // What the computer starts a thread without a project with.
            None => format!(
                "{} · {}",
                harness_name(Provider::ClaudeCode),
                mode_label(PermissionMode::Default)
            ),
        };
        let here = match form.when {
            AutoWhen::Daily { minute, .. } => self.here(minute, now, phone),
            AutoWhen::Every { .. } => None,
        };
        let archived =
            like.is_some_and(|t| t.archived) && !matches!(form.target, AutoWhere::New { .. });
        let wrong = match form.when {
            AutoWhen::Daily { days, .. } if days & WEEK == 0 => "Choose a day",
            AutoWhen::Every { minutes } if minutes < SHORTEST => "5 minutes or more",
            AutoWhen::Every { minutes } if minutes > LONGEST => "A year at most",
            _ if place.is_empty() => "Choose where it runs",
            _ if archived => "That thread is archived",
            _ => "",
        };
        AutoSays {
            place,
            here: here.unwrap_or_default(),
            like: as_name.map_or(String::new(), |n| {
                format!("Same agent and permissions as {n}")
            }),
            agent,
            alone: runs.is_some_and(|s| s.permission_mode == PermissionMode::BypassPermissions),
            wrong: wrong.to_owned(),
        }
    }

    /// What the form makes of the automation that it is for, or a new one.
    fn filled_in(&self, form: AutoForm) -> Result<Automation, CoreError> {
        let prompt = form.text.trim().to_owned();
        let says = self.auto_says(&form, now_ms(), &|_| 0);
        if prompt.is_empty() {
            return Err(failed("Say what should run"));
        }
        if !says.wrong.is_empty() {
            return Err(failed(says.wrong));
        }
        let trigger = match form.when {
            AutoWhen::Daily { minute, days } => Trigger::Daily {
                minute: minute.min(DAY as u16 - 1),
                days: days & WEEK,
            },
            AutoWhen::Every { minutes } => Trigger::Every { minutes },
        };
        let of_thread = self.like(&form.target).map(|t| t.project_id.clone());
        let (target, project_id) = match form.target {
            AutoWhere::New { project } => (AutomationTarget::NewThread, Some(ProjectId(project))),
            AutoWhere::Same { thread } => (AutomationTarget::Thread(ThreadId(thread)), of_thread),
            AutoWhere::Under { thread } => {
                (AutomationTarget::NewChild(ThreadId(thread)), of_thread)
            }
        };
        let project_id = project_id.ok_or_else(|| failed("Choose where it runs"))?;
        let old = self.automation(&form.id);
        if form.is_new && old.is_none() {
            return Ok(Automation {
                id: form.id,
                project_id,
                name: named(&prompt),
                prompt,
                trigger,
                target,
                enabled: true,
                created_by: None,
                last_run: None,
                next_run: None,
                last_error: None,
            });
        }
        let mut a = old.ok_or_else(|| failed("It was deleted"))?.clone();
        // A name of its own stays.
        if a.name == named(&a.prompt) {
            a.name = named(&prompt);
        }
        (a.prompt, a.trigger, a.target, a.project_id) = (prompt, trigger, target, project_id);
        Ok(a)
    }

    fn auto_picks(&self, to: &AutoWhere, search: &str) -> Vec<Pick> {
        let words: Vec<_> = search.split_whitespace().map(str::to_lowercase).collect();
        let has = |text: &str| {
            let text = text.to_lowercase();
            words.iter().all(|w| text.contains(w))
        };
        let pick = |id: &str, name: String, on: bool| Pick {
            id: id.to_owned(),
            name,
            on,
            free: true,
            missing: false,
            listed: false,
        };
        if let AutoWhere::New { project } = to {
            let its = self.projects.iter().filter(|p| has(&p.name));
            return its
                .map(|p| pick(&p.id.0, p.name.clone(), p.id.0 == *project))
                .collect();
        }
        let chosen = match to {
            AutoWhere::Same { thread } => thread,
            _ => "",
        };
        let mut its: Vec<_> = self.threads.iter().filter(|t| !t.archived).collect();
        its.sort_by_key(|t| std::cmp::Reverse(t.updated_at));
        let named = its.into_iter().filter(|t| has(&t.title));
        named
            .take(PICKS)
            .map(|t| pick(&t.id.0, t.title.clone(), t.id.0 == chosen))
            .collect()
    }
}

#[uniffi::export]
impl Core {
    /// Those of the computer in use, by project.
    pub fn automations(&self) -> Vec<AutoRow> {
        let phone = |at| self.listener.offset(at);
        lock(&self.inner).state.auto_rows(now_ms(), &phone)
    }

    pub fn automation(&self, id: String) -> Option<AutoInfo> {
        let me = lock(&self.inner);
        let a = me.state.automation(&id)?;
        Some(AutoInfo {
            row: me
                .state
                .auto_row(a, now_ms(), &|at| self.listener.offset(at)),
            text: a.prompt.clone(),
            place: me.state.auto_place(&a.target, &a.project_id),
            editable: me.state.auto_form(&id).is_some(),
            runs: me
                .state
                .runs_of(a, now_ms(), &|at| self.listener.offset(at)),
            // Only a thread that it made may settle itself.
            settles: (me.tracks_automations == Some(me.conn)
                && !matches!(a.target, AutomationTarget::Thread(_)))
            .then(|| {
                let log = me.state.auto_logs.get(&id);
                log.is_some_and(|l| l.options.settles)
            }),
        })
    }

    /// The form of an automation, or with an `id` of "" that of a new one that does `text`. None if
    /// it cannot be changed here, or there is nothing to run one in.
    pub fn automation_form(&self, id: String, text: String) -> Option<AutoForm> {
        let me = lock(&self.inner);
        match &*id {
            "" => me.state.new_form(text),
            id => me.state.auto_form(id),
        }
    }

    pub fn automation_says(&self, form: AutoForm) -> AutoSays {
        let phone = |at| self.listener.offset(at);
        lock(&self.inner).state.auto_says(&form, now_ms(), &phone)
    }

    /// The projects, or the threads, that one can be for in the place of `to`.
    pub fn automation_picks(&self, to: AutoWhere, search: String) -> Vec<Pick> {
        lock(&self.inner).state.auto_picks(&to, &search)
    }

    /// Save what the form says; with `run` it also runs now.
    pub async fn save_automation(&self, form: AutoForm, run: bool) -> Result<(), CoreError> {
        let a = lock(&self.inner).state.filled_in(form)?;
        match self.ask(Request::SaveAutomation(Box::new(a))).await? {
            Response::Automation(a) => {
                if run {
                    self.run_automation(a.id.clone());
                }
                lock(&self.inner).state.automation_saved(a);
                self.listener.changed();
                Ok(())
            }
            _ => Err(failed("Unexpected answer")),
        }
    }

    pub fn switch_automation(&self, id: String, on: bool) {
        let a = lock(&self.inner).state.automation(&id).cloned();
        if let Some(mut a) = a {
            a.enabled = on;
            self.change(Request::SaveAutomation(Box::new(a)));
        }
    }

    pub fn run_automation(&self, id: String) {
        self.change(Request::RunAutomation { id });
    }

    pub fn delete_automation(&self, id: String) {
        self.change(Request::DeleteAutomation { id });
    }

    /// Ask for the runs and options, of a computer that keeps them.
    pub async fn load_automations(&self) {
        {
            let me = lock(&self.inner);
            if me.tracks_automations != Some(me.conn) {
                return;
            }
        }
        let Ok(Response::AutomationLogs(logs)) = self.ask(Request::GetAutomationLogs).await else {
            return;
        };
        let logs: std::collections::HashMap<_, _> = (logs.into_iter())
            .map(|l| (l.automation_id.clone(), l))
            .collect();
        let mut me = lock(&self.inner);
        // Only news: the screen asks again when something changes.
        if me.state.auto_logs != logs {
            me.state.auto_logs = logs;
            drop(me);
            self.listener.changed();
        }
    }

    pub fn set_automation_settles(&self, id: String, on: bool) {
        let options = {
            let mut me = lock(&self.inner);
            let Some(log) = me.state.auto_logs.get_mut(&id) else {
                return;
            };
            log.options.settles = on;
            log.options.clone()
        };
        self.change(Request::SetAutomationOptions { id, options });
    }

    /// What the last settle deleted, in one line; "" if nothing.
    pub fn automations_gone(&self) -> String {
        match &lock(&self.inner).state.auto_gone {
            Some((_, gone)) => match gone.as_slice() {
                [one] => format!("Settled. Its automation “{}” is deleted.", one.name),
                many => format!("Settled. Its {} automations are deleted.", many.len()),
            },
            None => String::new(),
        }
    }

    pub fn dismiss_gone(&self) {
        lock(&self.inner).state.auto_gone = None;
        self.listener.changed();
    }

    /// The thread and the automations that went with it come back.
    pub fn undo_settle(&self) {
        let gone = {
            let mut me = lock(&self.inner);
            // What cannot be sent would be lost: keep the line.
            if me.state.conn != Link::Online {
                return;
            }
            me.state.auto_gone.take()
        };
        let Some((thread, automations)) = gone else {
            return;
        };
        self.settle(thread.0, false);
        for a in automations {
            self.change(Request::SaveAutomation(Box::new(a)));
        }
    }

    /// They can be shown: the computer has said which it has, now or before.
    pub fn has_automations(&self) -> bool {
        let me = lock(&self.inner);
        me.state.conn == Link::Online && !me.state.projects.is_empty()
            || !me.state.automations.is_empty()
    }
}

impl Core {
    /// Before `thread` is settled: what the computer deletes along with it.
    pub(crate) fn note_gone(&self, thread: &ThreadId, settled: bool) {
        let mut me = lock(&self.inner);
        let tracks = me.tracks_automations == Some(me.conn) && me.state.conn == Link::Online;
        if settled && tracks {
            let gone = me.state.ends_with(thread);
            if !gone.is_empty() {
                me.state.auto_gone = Some((thread.clone(), gone));
            }
        }
    }
}

impl State {
    pub fn automation_saved(&mut self, a: Automation) {
        match self.automations.iter_mut().find(|x| x.id == a.id) {
            Some(x) => *x = a,
            None => self.automations.push(a),
        }
    }
}
