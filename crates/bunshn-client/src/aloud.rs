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
/// A long paragraph is spoken in parts of about this length: speaking one takes a quarter as
/// long as hearing it, and the first must not take long.
const PART: usize = 300;
/// The very first part, which the user waits for.
const FIRST: usize = 120;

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
            None => parts(
                &spoken(&markdown[range.clone()]),
                if out.is_empty() { FIRST } else { PART },
            ),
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

/// `text` in parts of `PART` characters or less that end with a sentence, the first of `first` if
/// it has one so short. Only a sentence that is too long for a `Speak` is cut at a word.
fn parts(text: &str, first: usize) -> Vec<String> {
    let mut sentences = vec![String::new()];
    for word in text.split_inclusive(char::is_whitespace) {
        let last = sentences.last_mut().expect("never empty");
        if last.chars().count() + word.chars().count() > MAX_SPEAK_CHARS {
            // A word can be longer still.
            sentences.push(word.chars().take(MAX_SPEAK_CHARS).collect());
            continue;
        }
        last.push_str(word);
        if word.ends_with('\n') || word.trim_end().ends_with(['.', '?', '!', ':']) {
            sentences.push(String::new());
        }
    }
    let mut out: Vec<String> = Vec::new();
    for s in sentences {
        let most = if out.len() < 2 { first } else { PART };
        match out.last_mut() {
            Some(last) if last.chars().count() + s.chars().count() <= most => last.push_str(&s),
            _ => out.push(s),
        }
    }
    let kept = out.iter().map(|s| s.trim());
    // A line or an emoji has no sound.
    let kept = kept.filter(|s| s.chars().any(char::is_alphanumeric));
    kept.map(str::to_owned).collect()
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
    use super::{CODE, DIAGRAM, FIRST, PART, english, paragraphs, parts};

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
                "one\ntwo\n\nThere is a code block here.\nafter it",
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
    fn long_paragraphs_are_spoken_in_parts() {
        let sentence = "This one has a few words in it. ";
        let long = parts(&sentence.repeat(40), FIRST);
        assert!(long[0].len() <= FIRST && long[1].len() > FIRST);
        assert!(long.len() > 3);
        assert!(long.iter().all(|p| p.len() <= PART && p.ends_with("it.")));
        assert_eq!(long.join(" "), sentence.repeat(40).trim());
        let one = parts(&"word ".repeat(1000), FIRST);
        assert!(
            one.iter()
                .all(|p| p.chars().count() <= bunshn_protocol::MAX_SPEAK_CHARS)
        );
        assert_eq!(one.join(" "), "word ".repeat(1000).trim());
        assert_eq!(parts(&"ü".repeat(5000), FIRST)[0].chars().count(), 2000);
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
