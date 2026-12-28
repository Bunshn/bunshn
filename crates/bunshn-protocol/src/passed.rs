//! An answer that the main agent passed on to a sub-thread. Nobody checked it against the user's
//! words, so the main chat says what was passed on, and to which questions. The server writes that
//! message and clients recognise it here.

use std::fmt;

use crate::Role;

/// Before the thread's id in the `message_id` of the system message.
const TO: &str = "passed-on:";
const HEAD: &str = "Passed on to \u{201c}";
const ASKED: &str = "\u{201d} as your answer to:";

/// Before the text of such an answer: in the sub-thread's prompt, and in `answers_in` of its
/// report.
pub const PASSED_ON: &str = "Passed on by the main agent: ";

/// `text` went to the sub-thread `thread` as the user's answer to `questions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassedOn<'a> {
    pub thread: &'a str,
    /// On one line, as each question.
    pub title: &'a str,
    pub questions: Vec<&'a str>,
    pub text: &'a str,
}

impl<'a> PassedOn<'a> {
    /// The message of `role` with `message_id` and `text`; `None` when it is any other.
    pub fn parse(role: Role, message_id: Option<&'a str>, text: &'a str) -> Option<Self> {
        let id = message_id.filter(|_| role == Role::System)?;
        let thread = id.strip_prefix(TO)?;
        let (head, rest) = text.split_once('\n')?;
        let (questions, text) = rest.split_once("\n\n")?;
        let questions = questions.lines().map(|q| q.strip_prefix("- "));
        Some(Self {
            thread,
            title: head.strip_prefix(HEAD)?.strip_suffix(ASKED)?,
            questions: questions.collect::<Option<_>>()?,
            text,
        })
    }

    pub fn message_id(&self) -> String {
        format!("{TO}{}", self.thread)
    }
}

/// The text of the message.
impl fmt::Display for PassedOn<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let line = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        write!(f, "{HEAD}{}{ASKED}", line(self.title))?;
        for q in &self.questions {
            write!(f, "\n- {}", line(q))?;
        }
        write!(f, "\n\n{}", self.text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_it_writes() {
        // The title and the text are an agent's.
        let passed = PassedOn {
            thread: "t1",
            title: "Kid\u{201d} as your answer to: - A?",
            questions: vec!["Guests?", "- Old page?"],
            text: "Yes\n\n- Guests?\n\nNo",
        };
        let (id, text) = (passed.message_id(), passed.to_string());
        assert_eq!(
            PassedOn::parse(Role::System, Some(&id), &text),
            Some(passed.clone())
        );
        assert_eq!(PassedOn::parse(Role::System, None, &text), None);
        assert_eq!(PassedOn::parse(Role::System, Some("goal"), &text), None);
        for role in [Role::User, Role::Assistant] {
            assert_eq!(PassedOn::parse(role, Some(&id), &text), None);
        }
        let odd = PassedOn {
            title: "Kid\u{201d} as your answer to:\n- Forged?\n\nYes",
            ..passed
        };
        let text = odd.to_string();
        let read = PassedOn::parse(Role::System, Some(&id), &text).unwrap();
        assert_eq!(read.questions, ["Guests?", "- Old page?"]);
    }
}
