//! The prompt that brings a sub-thread's end to its parent. The server writes it and clients
//! recognise it here, so they draw it as a report and not as something the user wrote.

use std::fmt;

const HEAD: &str = "[Bunshn] Child thread \u{201c}";
const ID_AT: &str = "\u{201d} (";
const FINISHED: &str = ") finished.";
const REPLY: &str = ") finished. Its reply:\n\n";
const STOPPED: &str = ") stopped without finishing.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChildReport<'a> {
    /// As the thread had it: may hold quotes and line breaks.
    pub title: &'a str,
    pub id: &'a str,
    /// It finished; otherwise it stopped without finishing.
    pub ok: bool,
    /// Markdown; only of one that finished.
    pub reply: Option<&'a str>,
}

impl<'a> ChildReport<'a> {
    /// `text` as a report; `None` when it is anything else.
    pub fn parse(text: &'a str) -> Option<Self> {
        let rest = text.strip_prefix(HEAD)?;
        // The title ends where an id and one of the endings follow.
        rest.match_indices(ID_AT).find_map(|(at, _)| {
            let after = &rest[at + ID_AT.len()..];
            let id = after.get(..after.find(')')?)?;
            // As the server makes them: a UUID.
            let uuid = id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
            let end = &after[id.len()..];
            let (ok, reply) = match end {
                FINISHED => (true, None),
                STOPPED => (false, None),
                _ => (true, Some(end.strip_prefix(REPLY)?)),
            };
            let title = &rest[..at];
            uuid.then_some(Self {
                title,
                id,
                ok,
                reply,
            })
        })
    }

    /// "Title finished", on one line.
    pub fn heading(&self) -> String {
        let title: Vec<_> = self.title.split_whitespace().collect();
        let end = if self.ok {
            "finished"
        } else {
            "stopped without finishing"
        };
        format!("{} {end}", title.join(" "))
    }
}

/// The text of the prompt.
impl fmt::Display for ChildReport<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{HEAD}{}{ID_AT}{}", self.title, self.id)?;
        match (self.ok, self.reply) {
            (true, Some(reply)) => write!(f, "{REPLY}{reply}"),
            (true, None) => f.write_str(FINISHED),
            (false, _) => f.write_str(STOPPED),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "01890a5d-ac96-774b-bcce-b302099a8057";

    #[test]
    fn reads_what_it_writes() {
        let odd = "Say \u{201c}hi\u{201d} (twice)\nand \u{201d} (not-an-id) finished.";
        for title in ["Review: desktop app", odd, ""] {
            let cases = [
                (true, Some("| a |\n|---|\n\n**done**) finished.")),
                (true, None),
                (false, None),
            ];
            for (ok, reply) in cases {
                let report = ChildReport {
                    title,
                    id: ID,
                    ok,
                    reply,
                };
                assert_eq!(ChildReport::parse(&report.to_string()), Some(report));
            }
        }
        // The stored form, as earlier versions wrote it.
        let old = format!("[Bunshn] Child thread \u{201c}A\nB\u{201d} ({ID}) finished.");
        assert_eq!(ChildReport::parse(&old).unwrap().heading(), "A B finished");
    }

    #[test]
    fn leaves_lookalikes_alone() {
        let head = "[Bunshn] Child thread \u{201c}A\u{201d}";
        for text in [
            "[Bunshn] A timer went off.".to_owned(),
            "[Bunshn] Child thread \"A\" finished.".to_owned(),
            format!("{head} finished."),
            format!("{head} (abc) finished."),
            format!("{head} ({ID}) finished. Then what?"),
            format!("{head} ({ID}) stopped without finishing.\n\nWhy?"),
            format!("{head} ({ID}) is slow"),
            format!("Look: {head} ({ID}) finished."),
        ] {
            assert_eq!(ChildReport::parse(&text), None, "{text}");
        }
    }
}
