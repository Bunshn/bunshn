//! The questions of one request, shown one at a time in both apps: which one, and when it goes on.

use bunshn_protocol::{HalfAnswer, Question};

/// What the user sees of a request with questions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Page {
    /// The question that shows, from 0.
    pub at: usize,
    pub of: usize,
    pub back: bool,
    /// "Next" shows, and is on once this question has an answer; on the last one "Submit" does.
    pub next: bool,
    /// Every question has an answer, so all of them may be sent.
    pub submit: bool,
}

/// Page `at` of `questions`, with what is filled in so far (as long, or shorter). Without `at` the
/// first one that has no answer: where the user left off, also on another device.
pub fn page(questions: &[Question], half: &[HalfAnswer], at: Option<usize>) -> Page {
    let of = questions.len();
    let done = |i: usize| (questions.get(i).zip(half.get(i))).is_some_and(|(q, h)| answered(q, h));
    let last = of.saturating_sub(1);
    let at = at.unwrap_or_else(|| (0..of).find(|i| !done(*i)).unwrap_or(last));
    let at = at.min(last);
    Page {
        at,
        of,
        back: at > 0,
        next: at < last && done(at),
        submit: at == last && (0..of).all(done),
    }
}

impl Page {
    /// "1 of 2"; empty when there is only one.
    pub fn label(&self) -> String {
        match self.of {
            0 | 1 => String::new(),
            of => format!("{} of {of}", self.at + 1),
        }
    }
}

fn answered(q: &Question, h: &HalfAnswer) -> bool {
    let types = q.allow_other || q.options.is_empty();
    !h.picks.is_empty() || (types && !h.typed.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_come_in_order_and_go_out_together() {
        let question = |allow_other| Question {
            header: String::new(),
            question: "Which?".into(),
            options: vec![bunshn_protocol::QuestionOption {
                label: "A".into(),
                description: String::new(),
            }],
            multi_select: false,
            allow_other,
        };
        let two = [question(true), question(false)];
        let pick = |s: &str| HalfAnswer {
            picks: vec![s.into()],
            typed: String::new(),
        };
        let typed = |s: &str| HalfAnswer {
            picks: Vec::new(),
            typed: s.into(),
        };
        let see = |half: &[HalfAnswer], at| {
            let p = page(&two, half, at);
            (p.label(), p.back, p.next, p.submit)
        };
        let is = |l: &str, back, next, submit| (l.to_owned(), back, next, submit);
        assert_eq!(see(&[], None), is("1 of 2", false, false, false));
        assert_eq!(see(&[typed(" ")], None), is("1 of 2", false, false, false));
        // Picked: the page stays until the user goes on.
        assert_eq!(see(&[pick("A")], Some(0)), is("1 of 2", false, true, false));
        assert_eq!(see(&[pick("A")], Some(1)), is("2 of 2", true, false, false));
        // Found again later: the one that is still open.
        assert_eq!(see(&[typed("mine")], None).0, "2 of 2");
        // The second takes no words of the user's own.
        let own = [pick("A"), typed("mine")];
        assert!(!see(&own, Some(1)).3);
        let all = [pick("A"), pick("A")];
        assert_eq!(see(&all, None), is("2 of 2", true, false, true));
        // Back on the first one, nothing is sent from there.
        assert_eq!(see(&all, Some(0)), is("1 of 2", false, true, false));
        assert_eq!(see(&all, Some(9)).0, "2 of 2");
        let one = page(&two[..1], &all, None);
        assert!(one.submit && !one.next && one.label().is_empty());
        assert!(!page(&two, &[HalfAnswer::default(), pick("A")], Some(1)).submit);
    }
}
