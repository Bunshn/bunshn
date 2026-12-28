//! What a search looks for in a text: the same on the server, which finds it, and in the apps,
//! which mark it.

use std::borrow::Cow;
use std::ops::Range;

use bunshn_protocol::{ChildReport, Role, Snippet, split_attachments};

use crate::review;

/// Characters of text before the match in a snippet, and in all of it.
const LEAD: usize = 40;
const LINE: usize = 180;
/// Bytes of a line whose markup is left in: each sign looks through the line for its other half.
const LONG: usize = 4096;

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
/// that the server puts around a sub-thread's reply, and without the paths of sent files, or the
/// tags and the code of comments (`review`).
pub fn shown(role: Role, text: &str) -> Cow<'_, str> {
    if role != Role::User {
        return text.into();
    }
    match ChildReport::parse(text) {
        Some(report) => report.reply.unwrap_or_default().into(),
        None => {
            let said = split_attachments(text).1;
            match review::split(&said) {
                (_, comments) if comments.is_empty() => said,
                (typed, comments) => review::parts(typed, &comments).join(review::GAP).into(),
            }
        }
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

    /// Whether a name, such as a title, has it. The signs between its words are not held against
    /// it: `entry-point` finds "Entry point".
    pub fn is_in_name(&self, text: &str) -> bool {
        if self.is_in(text) || self.ends_word {
            return self.is_in(text);
        }
        let all = self.text();
        let said = all.trim_end_matches([',', '.', ';', ':', '!', '?']);
        let words: Vec<_> = said
            .split(|c: char| !c.is_alphanumeric())
            .filter_map(|w| Term::new(w, true, false))
            .collect();
        // Of `#12` and `c++` the signs count.
        let plain = words.len() > 1 || said.chars().all(char::is_alphanumeric);
        plain && !words.is_empty() && words.iter().all(|w| w.is_in(text))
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

/// [`snippet`] of a message, for `text` as [`shown`] gives it: without the Markdown that the chat
/// draws, unless a match is in just that, as in the address of a link.
pub fn message_snippet(role: Role, message: &str, terms: &[Term]) -> Snippet {
    let text = shown(role, message);
    // What the user wrote is drawn as it is.
    if role != Role::User || ChildReport::parse(message).is_some() {
        let plain = plain(&text);
        if terms.iter().all(|t| t.is_in(&plain)) {
            return snippet(&plain, terms);
        }
    }
    snippet(&text, terms)
}

/// Markdown as the text it is drawn as, near enough for one line of it. Code stays as it is.
fn plain(markdown: &str) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut fence = None;
    for line in markdown.lines() {
        let mut rest = line.trim_start();
        let mark = ["```", "~~~"].into_iter().find(|f| rest.starts_with(f));
        if mark.is_some() && (fence.is_none() || fence == mark) {
            fence = if fence.is_none() { mark } else { None };
            continue;
        }
        if fence.is_some() || line.len() > LONG {
            out.push_str(line);
            out.push('\n');
            continue;
        }
        while let Some(quoted) = rest.strip_prefix('>') {
            rest = quoted.trim_start();
        }
        // A rule, or the line under the head of a table.
        let ruled = |c| matches!(c, '-' | '*' | '_' | '=' | '|' | ':' | ' ');
        if rest.len() > 2 && rest.chars().all(ruled) {
            continue;
        }
        let title = rest.trim_start_matches('#');
        if rest.len() - title.len() <= 6 && title.starts_with(' ') {
            rest = title.trim_start();
        }
        for sign in ["- ", "* ", "+ ", "[ ] ", "[x] ", "[X] "] {
            rest = rest.strip_prefix(sign).unwrap_or(rest);
        }
        if rest.starts_with('|') {
            inline(&rest.replace('|', " "), &mut out);
        } else {
            inline(rest, &mut out);
        }
        out.push('\n');
    }
    out
}

/// A line without the signs around code, bold, italic, struck and linked text.
fn inline(line: &str, out: &mut String) {
    let mut rest = line;
    // The signs that end what has begun.
    let mut open: Vec<&str> = Vec::new();
    let mut before = ' ';
    while let Some(c) = rest.chars().next() {
        let run = &rest[..rest.len() - rest.trim_start_matches(c).len()];
        let after = &rest[run.len()..];
        let next = after.chars().next().unwrap_or(' ');
        #[cfg(test)]
        if "`*_~![".contains(c) {
            // The most that the look for its other half can read.
            tests::READ.set(tests::READ.get() + rest.len());
        }
        // What is written instead of the sign, and what goes on after it.
        let (text, tail) = match c {
            '\\' if rest[1..].starts_with(|c: char| c.is_ascii_punctuation()) => {
                rest[1..].split_at(1)
            }
            '`' => match after.find(run) {
                Some(end) => (&after[..end], &after[end + run.len()..]),
                None => (run, after),
            },
            '*' | '_' | '~' => {
                // `snake_case` and `2 * 3` have no signs.
                let word = |c: char| c == '_' || c.is_alphanumeric();
                let ends = !before.is_whitespace() && (c != '_' || !word(next));
                let begins = !next.is_whitespace() && (c != '_' || !word(before));
                if ends && open.last() == Some(&run) {
                    open.pop();
                    ("", after)
                } else if begins && (c != '~' || run.len() == 2) && closes(after, run) {
                    open.push(run);
                    ("", after)
                } else {
                    (run, after)
                }
            }
            '!' if after.starts_with('[') && link(after).is_some() => ("", after),
            '[' if link(rest).is_some() => {
                let (label, tail) = link(rest).unwrap_or_default();
                inline(label, out);
                ("", tail)
            }
            _ => rest.split_at(c.len_utf8()),
        };
        out.push_str(text);
        before = rest[..rest.len() - tail.len()]
            .chars()
            .next_back()
            .unwrap_or(' ');
        rest = tail;
    }
}

/// Whether `sign` comes again in `text`, right after something.
fn closes(text: &str, sign: &str) -> bool {
    text.match_indices(sign)
        .any(|(i, _)| i > 0 && !text[..i].ends_with(char::is_whitespace))
}

/// The label of the `[label](address)` that `text` starts with, and what follows it.
fn link(text: &str) -> Option<(&str, &str)> {
    let (label, rest) = text.strip_prefix('[')?.split_once("](")?;
    let (address, rest) = rest.split_once(')')?;
    (!label.contains(['[', ']']) && !address.contains(' ')).then_some((label, rest))
}

/// A single letter finds too much, unless it is a whole word, as in Chinese or Japanese.
pub fn enough(query: &str) -> bool {
    query.chars().count() > 1 || !query.is_ascii()
}

/// A snippet that has its first match within `lead` characters, for a narrow place.
pub fn near(s: &Snippet, lead: usize) -> Snippet {
    let first = s.marks.first().map_or(0, |m| m.0 as usize);
    let Some(before) = s.text.get(..first) else {
        return s.clone();
    };
    let from = before.char_indices().rev().take(lead).last();
    let from = from.map_or(first, |(i, _)| i);
    if from <= '…'.len_utf8() {
        return s.clone();
    }
    // From the start of a word, if one starts there.
    let from = before[from..].find(' ').map_or(from, |i| from + i + 1);
    let by = |at: u32| at.saturating_sub(from as u32) + '…'.len_utf8() as u32;
    Snippet {
        text: format!("…{}", &s.text[from..]),
        marks: s.marks.iter().map(|&(a, b)| (by(a), by(b))).collect(),
    }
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

    std::thread_local! {
        /// Bytes that `inline` may have read again for the signs in a text.
        pub static READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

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
    fn a_name_is_found_whatever_the_signs_in_it() {
        let named = |query: &str, name: &str| {
            let terms = terms(query);
            terms.iter().all(|t| t.anywhere().is_in_name(name))
        };
        let title = "Explain the entry point";
        for query in [
            "entry point",
            "point entry",
            "ntry poi",
            "entry-point",
            "the/entry",
            "entry, point",
        ] {
            assert!(named(query, title), "{query}");
        }
        assert!(named("entry point", "Entry-point, again"));
        for query in [
            "entry points",
            "\"point entry\"",
            "\"entry-point\"",
            "exit-point",
        ] {
            assert!(!named(query, title), "{query}");
        }
        // One word with a sign is no less than that.
        assert!(!named("#12", "12 fixes") && named("#12", "#12 Faster lexer"));
        assert!(!named("c++", "Clean up"));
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
    fn a_messages_snippet_has_no_markup() {
        let of = |role, text: &str, query: &str| {
            let s = message_snippet(role, text, &terms(query));
            let marks = s.marks.iter();
            let marks = marks.map(|&(a, b)| s.text[a as usize..b as usize].to_owned());
            (marks.collect::<Vec<_>>().join("|"), s.text)
        };
        let text = "## Found it\n\nThe **retry budget** is spent.\n\n- Raise it";
        let (marks, line) = of(Role::Assistant, text, "\"retry budget\"");
        assert_eq!(line, "Found it The retry budget is spent. Raise it");
        assert_eq!(marks, "retry budget");
        // The user's own text is drawn as it was typed.
        assert_eq!(of(Role::User, "**bold** é", "bold").1, "**bold** é");
        // Only the markup has it: better raw than without the match.
        let link = "see [here](https://x.test/needle)";
        assert_eq!(
            of(Role::Assistant, link, "needle"),
            ("needle".into(), link.into())
        );
        assert_eq!(of(Role::Assistant, link, "here").1, "see here");
    }

    #[test]
    fn markdown_becomes_the_text_it_is_drawn_as() {
        for (markdown, text) in [
            ("a *b* __c__ ***d*** ~~e~~ _f_", "a b c d e f"),
            ("**é** and **a *b* c**", "é and a b c"),
            (
                "snake_case_name, 2 * 3 * 4, ~5, **",
                "snake_case_name, 2 * 3 * 4, ~5, **",
            ),
            ("`a_*b*` and ``x ` y``, `open", "a_*b* and x ` y, `open"),
            ("> - [x] done [**now**](u) ![pic](p.png)", "done now pic"),
            ("| a | b |\n|---|:-:|\n| **c** | d |", "a b c d"),
            ("one\n\n---\n#tag \\*kept\\*", "one #tag *kept*"),
            (
                "```rust\n# let **x** = 5;\n```\nend",
                "# let **x** = 5; end",
            ),
            ("[1] arr[0](x y) \\", "[1] arr[0](x y) \\"),
        ] {
            let got = plain(markdown);
            let got: Vec<_> = got.split_whitespace().collect();
            assert_eq!(got.join(" "), text, "{markdown}");
        }
    }

    /// Signs without end, as an agent could send them, take no time. Counted, not timed: a busy
    /// computer takes longer for the same work.
    #[test]
    fn signs_without_end_are_read_a_few_times_only() {
        for signs in ["_a ", "[", "`a ``b ", "**a "] {
            // One long line, and many that are just short enough to be looked through.
            let most = LONG / signs.len();
            for text in [
                signs.repeat(30_000),
                format!("{}\n", signs.repeat(most)).repeat(10),
            ] {
                READ.set(0);
                plain(&text);
                let times = READ.get() / text.len();
                assert!(times <= LONG, "{signs}: each byte read {times} times");
            }
        }
    }

    #[test]
    fn only_what_the_chat_shows_is_looked_in() {
        let report = ChildReport {
            title: "Audit",
            id: "01890a5d-ac96-774b-bcce-b302099a8057",
            ok: true,
            reply: Some("all **good**"),
            ..Default::default()
        };
        assert_eq!(shown(Role::User, &report.to_string()), "all **good**");
        let sent = bunshn_protocol::with_attachments(&["/data/a.png".into()], "look here");
        assert_eq!(shown(Role::User, &sent), "look here");
        assert_eq!(shown(Role::Assistant, &sent), sent);
        let mut c = review::Comment::new("src/a.rs", 3..=3, false, vec!["+code".into()]);
        c.text = "Why?".into();
        let sent = review::join("Fix", std::slice::from_ref(&c));
        assert_eq!(shown(Role::User, &sent), "Fix\n\nWhy?");
        assert_eq!(shown(Role::User, &review::join("", &[c])), "Why?");
    }

    #[test]
    fn a_narrow_place_starts_close_to_the_match() {
        let long = "one two three four five six seven needle and more";
        let s = snippet(long, &terms("needle"));
        let short = near(&s, 12);
        assert_eq!(short.text, "…six seven needle and more");
        let (a, b) = short.marks[0];
        assert_eq!(&short.text[a as usize..b as usize], "needle");
        assert_eq!(near(&s, 200), s);
        assert!(enough("ab") && enough("検") && !enough("a"));
    }
}
