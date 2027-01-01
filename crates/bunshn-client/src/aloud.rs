//! What of an agent's reply is read aloud, and how: the same in the desktop and on the phone.

use std::ops::Range;

use bunshn_protocol::MAX_SPEAK_CHARS;

/// The Kokoro voice until the user picks another.
pub const VOICE: &str = "bf_emma";
/// All of them: accent (a American, b British), f or m, a name.
#[rustfmt::skip]
pub const VOICES: [&str; 28] = [
    "bf_alice", "bf_emma", "bf_isabella", "bf_lily", "bm_daniel", "bm_fable", "bm_george",
    "bm_lewis", "af_alloy", "af_aoede", "af_bella", "af_heart", "af_jessica", "af_kore",
    "af_nicole", "af_nova", "af_river", "af_sarah", "af_sky", "am_adam", "am_echo", "am_eric",
    "am_fenrir", "am_liam", "am_michael", "am_onyx", "am_puck", "am_santa",
];
/// What `VOICE` needs on the disk; another voice half a megabyte more.
pub const SIZE: u64 = 334_238_096;
/// Said in place of what cannot be read.
pub const CODE: &str = "There is a code block here.";
pub const DIAGRAM: &str = "There is a diagram here.";
/// A sentence shorter than this is spoken with the next: it would be over before the next one
/// is ready.
const SHORT: usize = 40;
/// The very first sentence, which the user waits for, is cut at a pause if it is longer.
const FIRST: usize = 120;
/// A full stop after these ends no sentence.
const ABBREVIATIONS: [&str; 12] = [
    "e.g.", "i.e.", "cf.", "vs.", "mr.", "mrs.", "ms.", "dr.", "prof.", "st.", "approx.", "fig.",
];
/// A paragraph, heading, list, table or code block of a reply.
#[derive(Debug, PartialEq)]
pub struct Paragraph {
    /// Where it is in the Markdown.
    pub range: Range<usize>,
    /// One `Speak` each.
    pub say: Vec<String>,
}

/// The reply in the order it is read. `diagram` tells one from code by the word after its fence.
pub fn paragraphs(markdown: &str, diagram: impl Fn(&str) -> bool) -> Vec<Paragraph> {
    let mut blocks: Vec<(Range<usize>, Option<&'static str>)> = Vec::new();
    // The fence that is open: its characters, and whether it belongs to a list.
    let mut fence: Option<(&str, bool)> = None;
    let (mut pos, mut blank) = (0, true);
    for line in markdown.split_inclusive('\n') {
        let at = pos..pos + line.trim_end().len();
        pos += line.len();
        let text = line.trim();
        let grow = |blocks: &mut Vec<(Range<usize>, _)>| {
            if let Some(last) = blocks.last_mut() {
                last.0.end = at.end.max(last.0.end);
            }
        };
        if let Some((mark, _)) = fence {
            grow(&mut blocks);
            if text.starts_with(mark) && text.trim_start_matches(&mark[..1]).is_empty() {
                (fence, blank) = (None, true);
            }
            continue;
        }
        if text.is_empty() {
            blank = true;
            continue;
        }
        // More of a list, whose lines stand further in.
        let inside = line.starts_with(['\t', ' ']) && line.trim_start().len() + 2 <= line.len();
        let inside = inside && !blocks.is_empty();
        let ch = text.chars().next().filter(|c| matches!(c, '`' | '~'));
        let run = ch.map_or(0, |c| text.len() - text.trim_start_matches(c).len());
        if run >= 3 && !text[run..].contains('`') {
            fence = Some((&text[..run], inside));
            if inside {
                grow(&mut blocks);
            } else {
                let info = text[run..].split_whitespace().next().unwrap_or_default();
                blocks.push((at, Some(if diagram(info) { DIAGRAM } else { CODE })));
            }
            continue;
        }
        let heading = text.starts_with('#');
        if inside || !(blank || heading) {
            grow(&mut blocks);
        } else {
            blocks.push((at, None));
        }
        // What follows a heading is a paragraph of its own.
        blank = heading;
    }
    let mut out: Vec<Paragraph> = Vec::new();
    for (range, name) in blocks {
        let say = match name {
            Some(name) => vec![name.to_owned()],
            None => sentences(&spoken(&markdown[range.clone()]), out.is_empty()),
        };
        // Two skipped blocks in a row say so once.
        let again = name.is_some() && out.last().is_some_and(|p| p.say == say);
        if !say.is_empty() && !again {
            out.push(Paragraph { range, say });
        }
    }
    out
}

/// A paragraph without its marks. Code in a list is named.
fn spoken(markdown: &str) -> String {
    let (mut text, mut fence) = (String::new(), None::<&str>);
    for line in markdown.lines() {
        let line = line.trim();
        let run = line.len() - line.trim_start_matches('`').len();
        match fence {
            Some(mark) if line.starts_with(mark) => fence = None,
            Some(_) => {}
            None if run >= 3 && !line[run..].contains('`') => {
                fence = Some(&line[..run]);
                text.push_str(CODE);
                text.push('\n');
            }
            None => {
                text.push_str(line);
                text.push('\n');
            }
        }
    }
    plain(&text)
}

/// Markdown without its marks, for text to speech. Rough on purpose: a mark that stays is a word
/// read oddly, not a lost one.
pub fn plain(markdown: &str) -> String {
    let mut out = String::new();
    for line in markdown.lines() {
        let line = line.trim_start().trim_start_matches(['#', '>', ' ']);
        let line = line.strip_prefix("- ").unwrap_or(line);
        let mut rest = line;
        while let Some(c) = rest.chars().next() {
            rest = &rest[c.len_utf8()..];
            match c {
                '*' | '`' | '\\' | '[' => {}
                // "](address)" ends a link.
                ']' if rest.starts_with('(') => {
                    rest = rest.find(')').map_or("", |i| &rest[i + 1..]);
                }
                _ => out.push(c),
            }
        }
        out.push('\n');
    }
    out.trim().to_owned()
}

/// Plain `text` in sentences, one `Speak` each. `first` says that it is the start of a reply.
/// Rough on purpose: a wrong cut is a pause in an odd place.
pub fn sentences(text: &str, first: bool) -> Vec<String> {
    let mut found = vec![String::new()];
    let mut words = text.split_inclusive(char::is_whitespace).peekable();
    while let Some(word) = words.next() {
        let last = found.last_mut().expect("never empty");
        if last.chars().count() + word.chars().count() > MAX_SPEAK_CHARS {
            // A word can be longer still.
            found.push(word.chars().take(MAX_SPEAK_CHARS).collect());
            continue;
        }
        // "1." at the start of a line numbers a list.
        let number =
            last.trim().is_empty() && word.trim().trim_end_matches('.').parse::<u32>().is_ok();
        last.push_str(word);
        // A line break ends one too, unless the sentence was only wrapped.
        let next = words.peek().copied();
        let goes_on = next.is_some_and(|n| n.starts_with(char::is_lowercase));
        if (word.ends_with('\n') && !goes_on) || (!number && !goes_on && ends(word)) {
            found.push(String::new());
        }
    }
    // A line or an emoji has no sound.
    found.retain(|s| s.chars().any(char::is_alphanumeric));
    if first && let Some(cut) = found.first().and_then(|s| pause(s)) {
        let rest = found[0].split_off(cut);
        found.insert(1, rest);
    }
    let mut out: Vec<String> = Vec::new();
    for s in found {
        // The very first is kept short: the user waits for it.
        let most = if first && out.len() == 1 {
            FIRST
        } else {
            MAX_SPEAK_CHARS
        };
        match out.last_mut() {
            Some(last)
                if last.trim().chars().count() < SHORT
                    && last.chars().count() + s.chars().count() <= most =>
            {
                last.push_str(&s)
            }
            _ => out.push(s),
        }
    }
    out.iter().map(|s| s.trim().to_owned()).collect()
}

/// Whether a sentence ends with `word`. The caller knows that "etc. and so on" goes on.
fn ends(word: &str) -> bool {
    let word = word
        .trim_end()
        .trim_end_matches(['"', '\'', ')', ']', '\u{201d}', '\u{2019}']);
    if !word.ends_with(['.', '?', '!']) {
        return false;
    }
    let word = word.trim_start_matches(['(', '[', '"', '\'', '\u{201c}', '\u{2018}']);
    let initial = word.len() == 2 && word.starts_with(|c: char| c.is_ascii_uppercase());
    let short = ABBREVIATIONS.iter().any(|a| word.eq_ignore_ascii_case(a));
    !(initial || short)
}

/// Where a long sentence has its last pause that keeps the start within `FIRST`.
fn pause(sentence: &str) -> Option<usize> {
    if sentence.chars().count() <= FIRST {
        return None;
    }
    let head = sentence
        .char_indices()
        .nth(FIRST)
        .map_or(sentence.len(), |(i, _)| i);
    let head = &sentence[..head];
    let at = [", ", "; ", ": "]
        .iter()
        .filter_map(|p| head.rfind(p))
        .max()?
        + 2;
    (at > SHORT).then_some(at)
}

/// Whether the English voice can read `text`: false only for what is clearly another language.
pub fn english(text: &str) -> bool {
    const ENGLISH: &str = " the a an and of to in is are it that this for with on you i not be was \
        as at or if by from can now have has will do does no so but we all when which there ";
    const OTHER: &str = " der die das und ist nicht ein eine ich sie mit auf den dem für wird im zu \
        le la les des et est une un dans pour que qui pas sur vous du au avec \
        el los las y en es por con para una se del \
        il di che per non sono della \
        o os um uma não com \
        de het een niet van dat zijn \
        och att det som är på jag inte og er på ikke \
        i w na się nie jest do że ve bir bu ";
    let letters = text.chars().filter(|c| c.is_alphabetic());
    let (all, foreign) = letters.fold((0, 0), |(all, foreign), c| {
        (all + 1, foreign + usize::from(!c.is_ascii()))
    });
    if foreign * 4 > all {
        return false;
    }
    let (mut own, mut other) = (0, 0);
    for word in text.split(|c: char| !c.is_alphanumeric() && c != '\'') {
        let word = format!(" {} ", word.to_lowercase());
        let known = |list: &str| word.len() > 2 && list.contains(&word);
        match (known(ENGLISH), known(OTHER)) {
            (true, false) => own += 1,
            (false, true) => other += 1,
            _ => {}
        }
    }
    other < 3 || other <= own * 2
}

#[cfg(test)]
mod tests {
    use super::{CODE, DIAGRAM, FIRST, english, paragraphs, sentences};

    fn read(md: &str) -> Vec<(&str, String)> {
        let all = paragraphs(md, |info| info == "mermaid");
        let one = |p: super::Paragraph| (&md[p.range], p.say.join(" / "));
        all.into_iter().map(one).collect()
    }

    #[test]
    fn a_reply_in_the_order_it_is_read() {
        let md = "# Why\nIt was **stale**, see [the file](src/a.rs).\nTwo lines.\n\n---\n\n\
            ```rust\nlet a = 1;\n\nlet b = 2;\n```\n```\nmore\n```\n\n~~~mermaid\nflowchart\n~~~\n\
            - one\n- two\n\n  ```sh\n  ls\n\n  ```\n  after it\n\nEnd.\n";
        let said = read(md);
        let texts: Vec<_> = said.iter().map(|(_, s)| s.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Why",
                "It was stale, see the file.\nTwo lines.",
                CODE,
                DIAGRAM,
                "one\ntwo\nThere is a code block here.\nafter it",
                "End.",
            ]
        );
        // What is marked is the paragraph as it is written.
        assert_eq!(said[0].0, "# Why");
        assert!(said[2].0.starts_with("```rust") && said[2].0.ends_with("2;\n```"));
        assert!(said[4].0.starts_with("- one") && said[4].0.ends_with("after it"));
        assert!(read("").is_empty() && read("\n---\n🎉\n").is_empty());
        // A fence that never closes, as in a reply that was stopped.
        assert_eq!(read("Look:\n```\nlet a").len(), 2);
    }

    #[test]
    fn a_paragraph_is_spoken_sentence_by_sentence() {
        let one = "The reconnect bug came from a timer that was never cancelled.";
        let two = "Does the fix keep a single timer per connection now?";
        let three = "It does, and every test of it passes on both of them!";
        let text = format!("{one} {two}\n{three}");
        assert_eq!(sentences(&text, false), [one, two, three]);
        // Abbreviations, initials, numbers, versions and list numbers do not end one.
        for whole in [
            "It reads many of them, e.g. Rust and TOML files, i.e. what we have.",
            "Ask Dr. Smith or J. Doe about version 2.5 of main.rs, etc. and so on.",
            "1. Open the settings and pick another voice from the list there.",
        ] {
            assert_eq!(sentences(whole, false), [whole]);
        }
        // A short sentence goes with the next one.
        let next = "Nothing else was changed in this one.";
        assert_eq!(
            sentences(&format!("Done. {next}"), false),
            [format!("Done. {next}")]
        );
        // At the start of a reply a long sentence is cut at a pause, and only there.
        let long = "Every client starts with a budget of three retries, and the server counts \
                    them down one by one while the connection stays open, until none is left.";
        let cut = sentences(long, true);
        assert_eq!(cut.len(), 2);
        assert!(
            cut[0].len() <= FIRST && cut[0].ends_with("retries,"),
            "{cut:?}"
        );
        assert_eq!(sentences(long, false), [long]);
        // Too long for one `Speak`.
        let words = sentences(&"word ".repeat(1000), false);
        assert!(
            words
                .iter()
                .all(|p| p.chars().count() <= bunshn_protocol::MAX_SPEAK_CHARS)
        );
        assert_eq!(words.join(" "), "word ".repeat(1000).trim());
        assert_eq!(sentences(&"ü".repeat(5000), true)[0].chars().count(), 2000);
        assert!(sentences("---\n🎉", true).is_empty());
    }

    #[test]
    fn what_the_voice_can_read() {
        for ok in [
            "Each client starts with a budget of three retries.",
            "Done.",
            "",
            "Renamed `die` to `das` in der.rs, and the tests of it are green.",
            "Café and naïve are spelled this way.",
        ] {
            assert!(english(ok), "{ok}");
        }
        for no in [
            "Jeder Client beginnt mit einem Budget, und die Anfrage ist nicht verloren.",
            "Chaque client commence avec un budget, et la requête est dans la file.",
            "Cada cliente empieza con un presupuesto y se pierde en el camino por las dudas.",
            "重试预算从三次开始。",
            "Каждый клиент начинает с трёх попыток.",
        ] {
            assert!(!english(no), "{no}");
        }
    }
}
