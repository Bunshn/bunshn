//! What a search looks for in a text: the same on the server, which finds it, and in the apps,
//! which mark it.

use std::borrow::Cow;
use std::ops::Range;

use bunshn_protocol::{ChildReport, Role, Snippet, split_attachments};

/// Characters of text before the match in a snippet, and in all of it.
const LEAD: usize = 40;
const LINE: usize = 180;

/// A piece of text to find, whatever its case. A space in it stands for any white space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Term {
    /// In lower case, with single spaces.
    text: Vec<char>,
    /// Not in the middle of a word.
    starts_word: bool,
    ends_word: bool,
}

/// The words of a query, each the start of a word to find. What is in "quotes" is one term, with
/// whole words; until its second quote is typed, the last word can go on.
pub fn terms(query: &str) -> Vec<Term> {
    let mut out = Vec::new();
    let parts: Vec<&str> = query.split('"').collect();
    for (i, part) in parts.iter().enumerate() {
        if i % 2 == 1 {
            let closed = i + 1 < parts.len();
            out.extend(Term::new(part, true, closed));
        } else {
            out.extend(
                part.split_whitespace()
                    .filter_map(|w| Term::new(w, true, false)),
            );
        }
    }
    out
}

/// What the chat shows of a message as text, which is what a search looks in: without the words
/// that the server puts around a sub-thread's reply, and without the paths of sent files.
pub fn shown(role: Role, text: &str) -> Cow<'_, str> {
    if role != Role::User {
        return text.into();
    }
    match ChildReport::parse(text) {
        Some(report) => report.reply.unwrap_or_default().into(),
        None => split_attachments(text).1,
    }
}

/// `text` as it is, anywhere, also inside a word.
pub fn literal(text: &str) -> Option<Term> {
    Term::new(text, false, false)
}

impl Term {
    fn new(text: &str, starts_word: bool, ends_word: bool) -> Option<Self> {
        let words: Vec<&str> = text.split_whitespace().collect();
        let text: Vec<char> = words
            .join(" ")
            .chars()
            .flat_map(char::to_lowercase)
            .collect();
        (!text.is_empty()).then_some(Self {
            text,
            starts_word,
            ends_word,
        })
    }

    /// The same text, also inside a word.
    pub fn anywhere(&self) -> Self {
        Self {
            starts_word: self.ends_word,
            ..self.clone()
        }
    }

    pub fn text(&self) -> String {
        self.text.iter().collect()
    }

    /// It must be whole words.
    pub fn ends_word(&self) -> bool {
        self.ends_word
    }

    /// Where it is in `text`, in order and without overlaps, as byte ranges.
    pub fn find_in(&self, text: &str) -> Vec<Range<usize>> {
        self.matches(text).collect()
    }

    pub fn is_in(&self, text: &str) -> bool {
        self.matches(text).next().is_some()
    }

    fn matches<'a>(&'a self, text: &'a str) -> impl Iterator<Item = Range<usize>> + 'a {
        let first = self.text[0];
        let mut at = 0;
        let mut before = None::<char>;
        std::iter::from_fn(move || {
            while let Some(c) = text[at..].chars().next() {
                let inside = first.is_alphanumeric() && before.is_some_and(char::is_alphanumeric);
                // Most characters end here.
                let begins = c == first
                    || c.is_ascii_uppercase() && c.to_ascii_lowercase() == first
                    || !c.is_ascii() && c.to_lowercase().next() == Some(first);
                if begins
                    && !(self.starts_word && inside)
                    && let Some(end) = self.ends_at(text, at)
                {
                    let found = at..end;
                    before = text[found.clone()].chars().next_back();
                    at = end;
                    return Some(found);
                }
                before = Some(c);
                at += c.len_utf8();
            }
            None
        })
    }

    /// Where it ends if it starts at `at`.
    fn ends_at(&self, text: &str, at: usize) -> Option<usize> {
        let mut rest = text[at..].char_indices().peekable();
        let mut n = 0;
        let mut end = at;
        while n < self.text.len() {
            let (i, c) = rest.next()?;
            end = at + i + c.len_utf8();
            if self.text[n] == ' ' {
                if !c.is_whitespace() {
                    return None;
                }
                while rest.next_if(|(_, c)| c.is_whitespace()).is_some() {}
                n += 1;
            } else {
                for l in c.to_lowercase() {
                    if self.text.get(n) != Some(&l) {
                        return None;
                    }
                    n += 1;
                }
            }
        }
        let goes_on = rest.peek().is_some_and(|(_, c)| c.is_alphanumeric());
        let word = self.text.last().is_some_and(|c| c.is_alphanumeric());
        (!(self.ends_word && word && goes_on)).then_some(end)
    }
}

/// Where any of the terms are in `text`, in order. Those that overlap are one.
pub fn marks(text: &str, terms: &[Term]) -> Vec<Range<usize>> {
    let mut all: Vec<Range<usize>> = terms.iter().flat_map(|t| t.matches(text)).collect();
    all.sort_by_key(|r| (r.start, r.end));
    let mut out: Vec<Range<usize>> = Vec::new();
    for r in all {
        match out.last_mut() {
            Some(l) if r.start < l.end => l.end = l.end.max(r.end),
            _ => out.push(r),
        }
    }
    out
}

/// One line of `text` around the longest term.
pub fn snippet(text: &str, terms: &[Term]) -> Snippet {
    let longest = terms.iter().max_by_key(|t| t.text.len());
    let hit = longest
        .and_then(|t| t.matches(text).next())
        .map_or(0, |r| r.start);
    // From the start of a word, at most `LEAD` characters before the match.
    let lead = text[..hit].char_indices().rev().take(LEAD).last();
    let mut from = lead.map_or(hit, |(i, _)| i);
    if from > 0
        && let Some((i, c)) = text[from..hit]
            .char_indices()
            .find(|(_, c)| c.is_whitespace())
    {
        from += i + c.len_utf8();
    }
    let mut line = String::new();
    if from > 0 {
        line.push('…');
    }
    let mut left = LINE;
    let mut gap = false;
    for c in text[from..].chars() {
        if c.is_whitespace() {
            gap = true;
            continue;
        }
        if left == 0 {
            line.push('…');
            break;
        }
        if std::mem::take(&mut gap) && !line.is_empty() && !line.ends_with('…') {
            line.push(' ');
        }
        line.push(c);
        left -= 1;
    }
    let marks = marks(&line, terms);
    Snippet {
        marks: marks
            .into_iter()
            .map(|r| (r.start as u32, r.end as u32))
            .collect(),
        text: line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found<'a>(query: &str, text: &'a str) -> Vec<&'a str> {
        marks(text, &terms(query))
            .into_iter()
            .map(|r| &text[r])
            .collect()
    }

    #[test]
    fn words_start_a_word_and_phrases_are_exact() {
        assert_eq!(found("pal", "Palette, a PAL, opal"), ["Pal", "PAL"]);
        assert_eq!(found("\"pal\"", "Palette, a PAL, opal"), ["PAL"]);
        assert_eq!(
            found("\"the store\"", "the\n  store. the stores"),
            ["the\n  store"]
        );
        // Still being typed: the last word can go on.
        assert_eq!(found("\"the sto", "the stores"), ["the sto"]);
        assert_eq!(found("store.rs", "store rs, store.rs"), ["store.rs"]);
        assert_eq!(found("get", "get_timeline(target)"), ["get"]);
        assert_eq!(found("straße ÉCOLE", "STRAßE école"), ["STRAßE", "école"]);
        assert!(terms(" \"\" ").is_empty());
    }

    #[test]
    fn a_literal_is_found_inside_words() {
        let all = |needle: &str, text: &str| literal(needle).unwrap().find_in(text).len();
        assert_eq!(all("AL", "pal, opal, a l"), 2);
        assert_eq!(all("aa", "aaaa"), 2);
        assert_eq!(all("a b", "a  b a\nb ab"), 2);
        assert_eq!(literal("  "), None);
    }

    #[test]
    fn a_snippet_is_one_line_around_the_match() {
        let text = format!(
            "{} the needle\n\nin {}",
            "hay ".repeat(50),
            "stack ".repeat(50)
        );
        let s = snippet(&text, &terms("needle"));
        assert!(s.text.starts_with("…hay ") && s.text.ends_with('…'));
        assert!(s.text.contains("the needle in stack"));
        assert!(s.text.chars().count() < 260);
        let marked: Vec<&str> = s
            .marks
            .iter()
            .map(|&(a, b)| &s.text[a as usize..b as usize])
            .collect();
        assert_eq!(marked, ["needle"]);
        assert_eq!(snippet("short", &terms("sho")).text, "short");
    }

    #[test]
    fn only_what_the_chat_shows_is_looked_in() {
        let report = ChildReport {
            title: "Audit",
            id: "01890a5d-ac96-774b-bcce-b302099a8057",
            ok: true,
            reply: Some("all **good**"),
        };
        assert_eq!(shown(Role::User, &report.to_string()), "all **good**");
        let sent = bunshn_protocol::with_attachments(&["/data/a.png".into()], "look here");
        assert_eq!(shown(Role::User, &sent), "look here");
        assert_eq!(shown(Role::Assistant, &sent), sent);
    }
}
