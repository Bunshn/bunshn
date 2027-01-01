//! How long the model takes to begin its answer, and how long it thinks, for the turn each thread
//! is in. Measured here, whichever harness runs, and kept in memory: the store writes it once, with
//! the end of the turn (`Store::finish_turn`).
//!
//! Thinking runs from its first sign to the end that the harness tells. Where it tells none, to
//! the last piece of thinking: what follows can be the model writing a long tool call, or a wait.
//!
//! What a harness streams comes by [`Clocks::streamed`]. The adapters tell the rest, because only
//! they know whether a tool call or a question is the model's own or that of an agent below it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use bunshn_protocol::{EphemeralEvent, ThreadId, TurnId};

/// What is stored of a turn, in milliseconds. `None`: no answer began, or no thinking was passed
/// on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Times {
    pub begin: Option<i64>,
    pub thinking: Option<i64>,
}

/// The most that is kept of one thought, in bytes.
const THOUGHT: usize = 4096;

/// A thought or a reply of the turn, for the events of observability.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub reply: bool,
    /// Unix ms it began.
    pub at: i64,
    pub ms: i64,
    /// A reply's message id; empty for a thought.
    pub key: String,
    /// A thought's words, as far as they are passed on; empty for a reply, which is a message.
    pub text: String,
}

/// A stretch of thinking that goes on.
#[derive(Debug)]
struct Stretch {
    from: Instant,
    last: Instant,
    /// The harness tells when it ends.
    told: bool,
    at: i64,
    text: String,
}

/// A reply that is streaming.
#[derive(Debug)]
struct Said {
    key: String,
    at: i64,
    from: Instant,
    last: Instant,
}

#[derive(Debug)]
struct Clock {
    turn: TurnId,
    /// When the agent was given the message.
    handed: Option<Instant>,
    begin: Option<Duration>,
    open: Option<Stretch>,
    thought: Option<Duration>,
    said: Option<Said>,
    spans: Vec<Span>,
    /// The turn has ended; only its snapshot is still taken.
    over: bool,
}

impl Clock {
    fn new(turn: TurnId) -> Self {
        Self {
            turn,
            handed: None,
            begin: None,
            open: None,
            thought: None,
            said: None,
            spans: Vec::new(),
            over: false,
        }
    }

    /// A sign of the answer, of any kind.
    fn sign(&mut self, now: Instant) {
        if let (None, Some(handed)) = (self.begin, self.handed) {
            self.begin = Some(now - handed);
        }
    }

    fn handed(&mut self, now: Instant) {
        self.close(None);
        self.handed.get_or_insert(now);
    }

    fn answers(&mut self, now: Instant) {
        self.sign(now);
        self.close(Some(now));
    }

    fn thinks(&mut self, now: Instant, told: bool) {
        self.sign(now);
        match &mut self.open {
            Some(s) if !told => s.last = now,
            // The last one never ended: the model was cut off and begins again.
            _ => {
                self.close(None);
                self.said_all();
                self.open = Some(Stretch {
                    from: now,
                    last: now,
                    told,
                    at: crate::store::now_ms(),
                    text: String::new(),
                });
            }
        }
    }

    /// The stretch ends: at `at` if the harness tells its ends, else with its last piece.
    fn close(&mut self, at: Option<Instant>) {
        if let Some(s) = self.open.take() {
            let end = at.filter(|_| s.told).unwrap_or(s.last);
            *self.thought.get_or_insert_default() += end - s.from;
            self.spans.push(Span {
                reply: false,
                at: s.at,
                ms: ((end - s.from).as_millis() as i64).max(1),
                key: String::new(),
                text: s.text,
            });
        }
    }

    /// Words of the reply `key` arrive.
    fn says(&mut self, now: Instant, key: &str) {
        self.answers(now);
        match &mut self.said {
            Some(s) if s.key == key => s.last = now,
            _ => {
                self.said_all();
                self.said = Some(Said {
                    key: key.to_owned(),
                    at: crate::store::now_ms(),
                    from: now,
                    last: now,
                });
            }
        }
    }

    fn said_all(&mut self) {
        self.spans.extend(self.said.take().map(|s| Span {
            reply: true,
            at: s.at,
            ms: (s.last - s.from).as_millis() as i64,
            key: s.key,
            text: String::new(),
        }));
    }

    fn times(&mut self, now: Instant) -> Times {
        self.close(Some(now));
        self.said_all();
        let ms = |d: Duration| d.as_millis() as i64;
        Times {
            begin: self.begin.map(ms),
            // It did think: 0 would say that it did not.
            thinking: self.thought.map(|d| ms(d).max(1)),
        }
    }
}

/// The clocks of the turns that run.
#[derive(Debug, Default)]
pub struct Clocks(RefCell<HashMap<ThreadId, Clock>>);

impl Clocks {
    fn with(&self, thread: &ThreadId, f: impl FnOnce(&mut Clock, Instant)) {
        if let Some(c) = self.0.borrow_mut().get_mut(thread).filter(|c| !c.over) {
            f(c, Instant::now());
        }
    }

    pub fn start(&self, thread: &ThreadId, turn: &TurnId) {
        let clock = Clock::new(turn.clone());
        self.0.borrow_mut().insert(thread.clone(), clock);
    }

    /// The agent is given the turn's message now. Once it was, what it is given later in the turn
    /// (a retry, a goal's next round) only ends what it was thinking.
    pub fn handed(&self, thread: &ThreadId) {
        self.with(thread, |c, now| c.handed(now));
    }

    /// What the agent said so far was not the answer to the turn's message, which begins only now.
    pub fn not_yet(&self, thread: &ThreadId) {
        self.with(thread, |c, _| c.begin = None);
    }

    /// Thinking begins, and [`Self::thought`] will tell its end.
    pub fn thinks(&self, thread: &ThreadId) {
        self.with(thread, |c, now| c.thinks(now, true));
    }

    pub fn thought(&self, thread: &ThreadId) {
        self.with(thread, |c, now| c.close(Some(now)));
    }

    /// The model is asked again. What it was thinking ended with the last piece of it, not now:
    /// the time between was a failure or a wait.
    pub fn again(&self, thread: &ThreadId) {
        self.with(thread, |c, _| c.close(None));
    }

    /// The model itself begins text or a tool call, or asks the user.
    pub fn answers(&self, thread: &ThreadId) {
        self.with(thread, |c, now| c.answers(now));
    }

    /// What every harness streams.
    pub fn streamed(&self, event: &EphemeralEvent) {
        match event {
            EphemeralEvent::TextDelta {
                thread_id,
                message_id,
                ..
            } => self.with(thread_id, |c, now| c.says(now, message_id)),
            EphemeralEvent::ReasoningDelta {
                thread_id, text, ..
            } => self.with(thread_id, |c, now| {
                c.thinks(now, false);
                if let Some(s) = &mut c.open {
                    let mut end = text.len().min(THOUGHT.saturating_sub(s.text.len()));
                    while !text.is_char_boundary(end) {
                        end -= 1;
                    }
                    s.text.push_str(&text[..end]);
                }
            }),
            _ => {}
        }
    }

    /// The turn has ended. What comes until it is stored is no longer part of it.
    pub fn over(&self, thread: &ThreadId) {
        self.with(thread, |c, now| {
            c.close(Some(now));
            c.over = true;
        });
    }

    /// The times of `turn`, if it was watched from its beginning, and what it thought and said.
    pub fn take(&self, thread: &ThreadId, turn: &TurnId) -> Option<(Times, Vec<Span>)> {
        let mut clocks = self.0.borrow_mut();
        clocks.get(thread).filter(|c| c.turn == *turn)?;
        let mut clock = clocks.remove(thread)?;
        let times = clock.times(Instant::now());
        Some((times, clock.spans))
    }

    /// What the turn that runs has thought and said so far, what still goes on not included.
    pub fn spans(&self, thread: &ThreadId) -> Vec<Span> {
        let clocks = self.0.borrow();
        let Some(c) = clocks.get(thread) else {
            return Vec::new();
        };
        let mut spans = c.spans.clone();
        // The reply being written too, so that it begins at the same time before and after.
        spans.extend(c.said.as_ref().map(|s| Span {
            reply: true,
            at: s.at,
            ms: (s.last - s.from).as_millis() as i64,
            key: s.key.clone(),
            text: String::new(),
        }));
        spans
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    enum Do {
        Handed,
        /// A piece of thinking.
        Piece,
        /// Thinking begins, and its end will be told.
        Thinks,
        Thought,
        Answers,
        Again,
        NotYet,
    }
    use Do::*;

    /// What happens at which millisecond, when the turn ends, and its times.
    #[test]
    fn what_counts() {
        #[allow(clippy::type_complexity)]
        let cases: &[(&str, &[(u64, Do)], u64, Option<i64>, Option<i64>)] = &[
            ("no answer", &[(5, Handed)], 100, None, None),
            (
                "no thinking is not 0",
                &[(5, Handed), (25, Answers), (60, Answers)],
                100,
                Some(20),
                None,
            ),
            (
                "begun by the agent",
                &[(5, Piece), (15, Piece), (20, Answers)],
                100,
                None,
                Some(10),
            ),
            (
                "up to the last piece, without the wait before the next step",
                &[(0, Handed), (10, Piece), (30, Piece), (900, Answers)],
                1000,
                Some(10),
                Some(20),
            ),
            (
                "up to the end that is told",
                &[(0, Handed), (10, Thinks), (20, Piece), (50, Thought)],
                1000,
                Some(10),
                Some(40),
            ),
            (
                "summed over the turn",
                &[
                    (0, Handed),
                    (10, Thinks),
                    (20, Thought),
                    (30, Answers),
                    (40, Piece),
                    (45, Piece),
                    (90, Answers),
                ],
                100,
                Some(10),
                Some(15),
            ),
            (
                "a question while it thinks",
                &[(0, Handed), (10, Thinks), (30, Answers), (900, Thought)],
                1000,
                Some(10),
                Some(20),
            ),
            (
                "stopped while it thinks",
                &[(0, Handed), (10, Thinks)],
                60,
                Some(10),
                Some(50),
            ),
            (
                "cut off, and asked again",
                &[
                    (0, Handed),
                    (10, Thinks),
                    (20, Piece),
                    (500, Again),
                    (510, Thinks),
                    (515, Thought),
                ],
                600,
                Some(10),
                Some(15),
            ),
            (
                "cut off, and thinks again",
                &[(0, Handed), (10, Thinks), (500, Thinks), (505, Thought)],
                600,
                Some(10),
                Some(5),
            ),
            (
                "one piece is not 0",
                &[(0, Handed), (10, Piece), (11, Answers)],
                100,
                Some(10),
                Some(1),
            ),
            (
                "given again",
                &[(0, Handed), (50, Handed), (60, Answers)],
                100,
                Some(60),
                None,
            ),
            (
                "the next round of a goal, after its check",
                &[
                    (0, Handed),
                    (10, Piece),
                    (30, Piece),
                    (500, Handed),
                    (510, Piece),
                ],
                600,
                Some(10),
                Some(20),
            ),
            (
                "behind a reply of the agent's own",
                &[(0, Handed), (10, Answers), (50, NotYet), (70, Answers)],
                100,
                Some(70),
                None,
            ),
        ];
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        for (what, steps, end, begin, thinking) in cases {
            let mut c = Clock::new(TurnId("t".into()));
            for (ms, step) in *steps {
                let now = at(*ms);
                match step {
                    Handed => c.handed(now),
                    Piece => c.thinks(now, false),
                    Thinks => c.thinks(now, true),
                    Thought => c.close(Some(now)),
                    Answers => c.answers(now),
                    Again => c.close(None),
                    NotYet => c.begin = None,
                }
            }
            let want = Times {
                begin: *begin,
                thinking: *thinking,
            };
            assert_eq!(c.times(at(*end)), want, "{what}");
        }
    }

    #[test]
    fn only_its_own_turn_and_nothing_after_its_end() {
        let clocks = Clocks::default();
        let (a, b) = (ThreadId("a".into()), ThreadId("b".into()));
        let (one, two) = (TurnId("1".into()), TurnId("2".into()));
        clocks.start(&a, &one);
        clocks.handed(&a);
        clocks.handed(&b);
        clocks.over(&a);
        clocks.answers(&a);
        assert_eq!(clocks.take(&a, &two).map(|w| w.0), None);
        assert_eq!(clocks.take(&b, &one).map(|w| w.0), None);
        let none = Times {
            begin: None,
            thinking: None,
        };
        assert_eq!(clocks.take(&a, &one).map(|w| w.0), Some(none));
        assert_eq!(clocks.take(&a, &one).map(|w| w.0), None);
    }
}
