//! What a harness's own sub-agents do: the line on their rows, and the steps and messages of one
//! that the user has open. The same in every Bunshn app; the server words the line with it too.

use std::collections::HashMap;

use bunshn_protocol::{HelperNow, HelperSteps, Request, ThreadId, Timeline, ToolCall};

use crate::words::{describe, ended_verb, one_line};

/// The most steps and messages kept of one helper, besides what it was asked.
pub const KEPT: usize = 200;
/// The most characters of its line.
const LINE: usize = 200;

/// A step in one line: "Reading a.txt", "Ran cargo test". `root` is the folder it runs in.
pub fn step_line(t: &ToolCall, root: &str) -> String {
    let d = describe(
        &t.name,
        &t.input_summary,
        &t.input_json,
        root,
        &str::to_owned,
    );
    let verb = t.ok.map_or(d.verb_run, |ok| ended_verb(d.verb, ok));
    cut(&format!("{verb} {}", d.target))
}

/// A message in one line.
pub fn said_line(text: &str) -> String {
    cut(&one_line(text))
}

fn cut(line: &str) -> String {
    line.trim().chars().take(LINE).collect()
}

/// What each helper did last, as far as the server has told.
#[derive(Debug, Default)]
pub struct Known(HashMap<ThreadId, HashMap<String, HelperNow>>);

impl Known {
    /// The answer to `Request::GetHelpers`.
    pub fn put(&mut self, thread: &ThreadId, all: Vec<HelperNow>) {
        for h in all {
            self.hear(thread, h);
        }
    }

    /// `EphemeralEvent::HelperChanged`. One that comes late changes nothing.
    pub fn hear(&mut self, thread: &ThreadId, h: HelperNow) {
        let its = self.0.entry(thread.clone()).or_default();
        if its.get(&h.call_id).is_none_or(|old| old.rev < h.rev) {
            its.insert(h.call_id.clone(), h);
        }
    }

    pub fn forget(&mut self, thread: &ThreadId) {
        self.0.remove(thread);
    }

    /// For `workers::Call::now`.
    pub fn now(&self, thread: &ThreadId, call: &str) -> Option<&HelperNow> {
        self.0.get(thread)?.get(call)
    }

    /// There are steps to open. If not, its harness tells none, or it was before they were kept.
    pub fn opens(&self, thread: &ThreadId, call: &str) -> bool {
        self.now(thread, call).is_some()
    }
}

/// The helper that the user looks at.
#[derive(Debug, Clone, PartialEq)]
pub struct Open {
    pub thread: ThreadId,
    pub call_id: String,
    /// What it was asked, did and said.
    pub timeline: Timeline,
    /// Older steps are not kept.
    pub cut: bool,
    rev: u64,
    asked: bool,
    /// It changed after what was asked for.
    again: bool,
}

impl Open {
    pub fn new(thread: ThreadId, call_id: String) -> Self {
        Self {
            thread,
            call_id,
            timeline: Timeline::default(),
            cut: false,
            rev: 0,
            asked: false,
            again: false,
        }
    }

    pub fn is(&self, thread: &ThreadId, call: &str) -> bool {
        self.thread == *thread && self.call_id == call
    }

    /// Ask for what is new: as it is opened, whenever it changed (`HelperChanged`), and when its
    /// call ended, as a change may have been lost. `None` while an answer is on its way, which
    /// [`Self::take`] follows up.
    pub fn ask(&mut self) -> Option<Request> {
        if self.asked {
            self.again = true;
            return None;
        }
        self.asked = true;
        Some(Request::GetHelper {
            thread_id: self.thread.clone(),
            call_id: self.call_id.clone(),
            after: self.rev,
        })
    }

    /// The answer, and what to ask for next.
    pub fn take(&mut self, new: HelperSteps) -> Option<Request> {
        self.asked = false;
        self.rev = self.rev.max(new.rev);
        self.cut |= new.cut;
        let t = &mut self.timeline;
        for m in new.messages {
            match t.messages.iter_mut().find(|old| old.id == m.id) {
                Some(old) => *old = m,
                None => t.messages.push(m),
            }
        }
        for c in new.tool_calls {
            match t.tool_calls.iter_mut().find(|old| old.call_id == c.call_id) {
                Some(old) => *old = c,
                None => t.tool_calls.push(c),
            }
        }
        self.trim();
        std::mem::take(&mut self.again).then(|| self.ask())?
    }

    /// The request failed or its connection is gone: the next [`Self::ask`] goes out.
    pub fn lost(&mut self) {
        (self.asked, self.again) = (false, false);
    }

    /// The server keeps no more either. The first message, what it was asked, stays.
    fn trim(&mut self) {
        let t = &mut self.timeline;
        while t.messages.len() + t.tool_calls.len() > KEPT + 1 {
            self.cut = true;
            // A step comes after the message it names.
            let said = t.messages.get(1).map(|m| m.id);
            let did = t.tool_calls.first().map(|c| c.after_message_id);
            match (said, did) {
                (Some(said), Some(did)) if did < said => drop(t.tool_calls.remove(0)),
                (Some(_), _) => drop(t.messages.remove(1)),
                (None, _) => drop(t.tool_calls.remove(0)),
            }
        }
        // A step whose message is gone, here or on the server, comes after the one before.
        for c in &mut t.tool_calls {
            let before = t.messages.iter().map(|m| m.id);
            let before = before.filter(|id| *id <= c.after_message_id);
            c.after_message_id = before.max().unwrap_or(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{Message, Role};

    use super::*;

    fn said(id: i64) -> Message {
        Message {
            id,
            thread_id: ThreadId("t".into()),
            role: Role::Assistant,
            text: format!("m{id}"),
            created_at: 0,
            message_id: None,
        }
    }

    fn did(call: &str, after: i64, ok: Option<bool>) -> ToolCall {
        ToolCall {
            thread_id: ThreadId("t".into()),
            call_id: call.into(),
            name: "Read".into(),
            input_summary: "a.txt".into(),
            input_json: r#"{"file_path":"/p/a.txt"}"#.into(),
            ok,
            output_excerpt: None,
            after_message_id: after,
            started_at: 0,
            finished_at: None,
        }
    }

    fn after(r: Option<Request>) -> Option<u64> {
        match r? {
            Request::GetHelper { after, .. } => Some(after),
            r => panic!("{r:?}"),
        }
    }

    #[test]
    fn an_open_helper_asks_once_at_a_time_and_only_for_what_is_new() {
        let mut o = Open::new(ThreadId("t".into()), "h".into());
        assert_eq!(after(o.ask()), Some(0));
        // It changed twice meanwhile: one question follows the answer.
        assert_eq!((after(o.ask()), after(o.ask())), (None, None));
        let page = |tool_calls, rev| HelperSteps {
            messages: vec![said(1)],
            tool_calls,
            rev,
            cut: false,
        };
        assert_eq!(after(o.take(page(vec![did("a", 1, None)], 2))), Some(2));
        assert_eq!(after(o.take(page(vec![did("a", 1, Some(true))], 3))), None);
        assert_eq!(o.timeline.messages.len(), 1);
        assert_eq!(o.timeline.tool_calls, [did("a", 1, Some(true))]);
        assert_eq!(after(o.ask()), Some(3));
        o.lost();
        assert_eq!(after(o.ask()), Some(3));
    }

    #[test]
    fn an_open_helper_drops_its_oldest_steps_but_not_what_it_was_asked() {
        let mut o = Open::new(ThreadId("t".into()), "h".into());
        let steps = (0..KEPT).map(|i| did(&format!("c{i}"), 1 + (i >= 5) as i64, Some(true)));
        o.take(HelperSteps {
            messages: vec![said(1), said(2), said(300)],
            tool_calls: steps.collect(),
            rev: 9,
            cut: false,
        });
        let ids: Vec<_> = o.timeline.messages.iter().map(|m| m.id).collect();
        assert_eq!((ids, o.cut), (vec![1, 2, 300], true));
        assert_eq!(o.timeline.tool_calls[0].call_id, "c2");
        // The server dropped the message of this one.
        o.take(HelperSteps {
            tool_calls: vec![did("late", 40, None)],
            rev: 10,
            ..HelperSteps::default()
        });
        let late = o.timeline.tool_calls.last().unwrap();
        assert_eq!((&*late.call_id, late.after_message_id), ("late", 2));
    }

    #[test]
    fn the_line_says_the_step_and_a_late_one_changes_nothing() {
        assert_eq!(step_line(&did("a", 0, None), "/p"), "Reading a.txt");
        assert_eq!(step_line(&did("a", 0, Some(true)), "/p"), "Read a.txt");
        let (mut k, t) = (Known::default(), ThreadId("t".into()));
        let now = |line: &str, rev| HelperNow {
            call_id: "h".into(),
            line: line.into(),
            said: false,
            rev,
        };
        assert!(!k.opens(&t, "h"));
        k.hear(&t, now("two", 2));
        k.put(&t, vec![now("one", 1)]);
        assert_eq!(k.now(&t, "h"), Some(&now("two", 2)));
        assert_eq!(said_line("## `a.rs` is fine\n- b"), "a.rs is fine");
    }
}
