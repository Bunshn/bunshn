//! The totals and the events of a thread, to read: what the computer's Observability shows of it,
//! in the words of `bunshn_client::figures`. The server works them out over the whole thread.

use bunshn_client::figures::{event_words, result_word, tiles, took};
use bunshn_protocol::{
    EventAsk, EventCursor, EventDetail, EventResult, Events, Figures, Request, Response,
    ThreadEvent, ThreadId,
};

use crate::{Core, Inner, Pending, Reply, lock};

/// Events asked for at first, and with each "Earlier events".
const PAGE: u32 = 50;

/// What is read of one thread.
#[derive(Default)]
pub(crate) struct Observed {
    /// The connection whose computer answers these requests.
    pub shows: Option<u64>,
    of: Option<ThreadId>,
    figures: Option<Figures>,
    /// Newest first.
    events: Vec<ThreadEvent>,
    next: Option<EventCursor>,
    /// The one opened, and what it holds once that came.
    open: Option<(String, Option<EventDetail>)>,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct FigureLine {
    pub label: String,
    pub value: String,
    pub bad: bool,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct EventLine {
    /// For `open_event`.
    pub thread_id: String,
    pub id: String,
    pub name: String,
    pub line: String,
    /// "2m 9s"; "" where it was not recorded.
    pub took: String,
    /// When it began, Unix ms.
    pub at: i64,
    pub failed: bool,
    /// "Failed", "Allowed"; "" for what went as it should.
    pub result: String,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Observation {
    /// Empty while they are on the way.
    pub totals: Vec<FigureLine>,
    /// Newest first.
    pub events: Vec<EventLine>,
    /// There are older ones.
    pub more: bool,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct EventText {
    pub id: String,
    pub input: String,
    pub output: String,
}

fn line(e: &ThreadEvent) -> EventLine {
    let (name, line) = event_words(e);
    let result = match e.result {
        EventResult::Done => "",
        r => result_word(r),
    };
    EventLine {
        thread_id: e.thread_id.0.clone(),
        id: e.id.clone(),
        name,
        line,
        took: e.ms.map_or_else(String::new, took),
        at: e.at,
        failed: e.result == EventResult::Failed,
        result: result.to_owned(),
    }
}

impl Inner {
    fn ask_events(&mut self, thread: ThreadId, after: Option<EventCursor>) {
        let from = after.clone();
        let ask = EventAsk {
            subs: true,
            after,
            limit: PAGE,
            ..Default::default()
        };
        let req = Request::GetEvents {
            thread_id: thread.clone(),
            ask,
        };
        self.request(req, Pending::Events(thread, from));
    }

    pub(crate) fn came_figures(&mut self, thread: ThreadId, reply: Reply) {
        if self.observed.of.as_ref() == Some(&thread)
            && let Ok(Response::Figures(f)) = reply
        {
            self.observed.figures = Some(*f);
        }
    }

    pub(crate) fn came_events(
        &mut self,
        thread: ThreadId,
        after: Option<EventCursor>,
        reply: Reply,
    ) {
        if self.observed.of.as_ref() != Some(&thread) {
            return;
        }
        let Ok(Response::Events(Events { events, next, .. })) = reply else {
            // "Earlier events" can be tried again.
            self.observed.next = after.or(self.observed.next.take());
            return;
        };
        match after {
            // The list must not have one twice.
            Some(_) => {
                for e in events {
                    let had = &self.observed.events;
                    if !had
                        .iter()
                        .any(|x| x.id == e.id && x.thread_id == e.thread_id)
                    {
                        self.observed.events.push(e);
                    }
                }
            }
            None => self.observed.events = events,
        }
        self.observed.next = next;
    }

    pub(crate) fn came_event(&mut self, reply: Reply) {
        if let Ok(Response::EventDetail(d)) = reply
            && let Some((id, text)) = &mut self.observed.open
            && *id == d.id
        {
            *text = Some(d);
        }
    }
}

#[uniffi::export]
impl Core {
    /// Ask for the totals and the newest events of a thread.
    pub fn read_figures(&self, thread_id: String) {
        let mut me = lock(&self.inner);
        if me.observed.shows != Some(me.conn) {
            return;
        }
        let thread = ThreadId(thread_id);
        if me.observed.of.as_ref() != Some(&thread) {
            let shows = me.observed.shows;
            me.observed = Observed {
                shows,
                of: Some(thread.clone()),
                ..Default::default()
            };
        }
        let req = Request::GetFigures {
            thread_id: thread.clone(),
            subs: true,
            turn: None,
        };
        me.request(req, Pending::Figures(thread.clone()));
        me.ask_events(thread, None);
    }

    /// `None`: the computer's Bunshn cannot say.
    pub fn observation(&self, thread_id: String) -> Option<Observation> {
        let me = lock(&self.inner);
        if me.observed.shows != Some(me.conn) {
            return None;
        }
        let own = me.observed.of.as_ref().is_some_and(|t| t.0 == thread_id);
        let figures = me.observed.figures.as_ref().filter(|_| own);
        let totals = figures.map(tiles).unwrap_or_default();
        Some(Observation {
            totals: totals
                .into_iter()
                .map(|f| FigureLine {
                    label: f.label,
                    value: f.value,
                    bad: f.bad,
                })
                .collect(),
            events: (me.observed.events.iter().filter(|_| own))
                .map(line)
                .collect(),
            more: own && me.observed.next.is_some(),
        })
    }

    pub fn earlier_events(&self) {
        let mut me = lock(&self.inner);
        let (Some(thread), Some(next)) = (me.observed.of.clone(), me.observed.next.take()) else {
            return;
        };
        me.ask_events(thread, Some(next));
    }

    /// Ask for the input and output of an event.
    pub fn open_event(&self, thread_id: String, id: String) {
        let mut me = lock(&self.inner);
        me.observed.open = Some((id.clone(), None));
        let req = Request::GetEventDetail {
            thread_id: ThreadId(thread_id),
            id,
        };
        me.request(req, Pending::Event);
    }

    /// Of the event last opened, once it came.
    pub fn event_text(&self) -> Option<EventText> {
        let me = lock(&self.inner);
        let d = me.observed.open.as_ref()?.1.as_ref()?;
        Some(EventText {
            id: d.id.clone(),
            input: d.input.chars().take(4000).collect(),
            output: d.output.chars().take(4000).collect(),
        })
    }
}
