//! English text to Kokoro's phoneme alphabet with the misaki dictionaries (Apache-2.0; "gold"
//! entries are checked by hand, "silver" ones are generated). Words the dictionaries lack are
//! spelt out (short, or all capitals) or read by rough letter rules: no espeak, which is GPL.
//!
//! shortcut: no part-of-speech tagging, so a word with two readings ("read", "live") always
//! gets its default one; upgrade if that is heard often.

use std::{collections::HashMap, path::Path};

use crate::Error;

pub struct Lexicon {
    words: HashMap<String, String>,
    british: bool,
}

impl Lexicon {
    /// Reads `<dir>/{gb,us}_{silver,gold}.json`.
    pub fn load(dir: &Path, british: bool) -> Result<Self, Error> {
        let mut words = HashMap::new();
        let lang = if british { "gb" } else { "us" };
        // Gold last: it overrides silver.
        for grade in ["silver", "gold"] {
            let path = dir.join(format!("{lang}_{grade}.json"));
            let text = std::fs::read_to_string(&path)
                .map_err(|e| Error::File(path.display().to_string(), e.to_string()))?;
            let map: HashMap<String, serde_json::Value> = serde_json::from_str(&text)
                .map_err(|e| Error::File(path.display().to_string(), e.to_string()))?;
            for (word, v) in map {
                // A plain reading, or readings by part of speech with a default.
                let reading = match &v {
                    serde_json::Value::String(s) => Some(s.clone()),
                    serde_json::Value::Object(o) => o
                        .get("DEFAULT")
                        .and_then(|d| d.as_str())
                        .or_else(|| o.values().find_map(|x| x.as_str()))
                        .map(str::to_owned),
                    _ => None,
                };
                if let Some(r) = reading {
                    words.insert(word, r);
                }
            }
        }
        Ok(Lexicon { words, british })
    }

    #[cfg(test)]
    pub(crate) fn from_pairs(pairs: &[(&str, &str)], british: bool) -> Self {
        Lexicon {
            words: pairs
                .iter()
                .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
                .collect(),
            british,
        }
    }

    /// The phonemes of `text`: words separated by spaces, punctuation kept as pauses.
    pub fn phonemes(&self, text: &str) -> String {
        let mut out = String::new();
        for token in tokens(text) {
            match token {
                Token::Punct(c) => {
                    // No pause marks in a row, and none before the first word.
                    let last = out.trim_end().chars().next_back();
                    if last.is_some_and(|l| !".,!?;:".contains(l)) {
                        out.truncate(out.trim_end().len());
                        out.push(c);
                        out.push(' ');
                    }
                }
                Token::Word(w) => {
                    out.push_str(&self.word(&w));
                    out.push(' ');
                }
            }
        }
        out.trim_end().to_owned()
    }

    fn word(&self, word: &str) -> String {
        if let Some(p) = self.known(word) {
            return p;
        }
        let letters = word.chars().filter(|c| c.is_alphabetic()).count();
        let capitals = word.chars().all(|c| !c.is_lowercase());
        // An unknown abbreviation or a very short word: say its letters.
        if (capitals && letters <= 5) || letters <= 2 {
            return self.spell(word);
        }
        self.guess(&word.to_lowercase())
    }

    fn get(&self, word: &str) -> Option<&String> {
        self.words.get(word)
    }

    /// A dictionary reading: the word as written, in lower case, or as a known word with
    /// "s", "ed" or "ing" added.
    fn known(&self, word: &str) -> Option<String> {
        let lower = word.to_lowercase();
        if let Some(p) = self.get(word).or_else(|| self.get(&lower)) {
            return Some(p.clone());
        }
        let w = lower.as_str();
        // The short vowel before "z" and "d" endings differs by accent.
        let schwa = if self.british { "ɪ" } else { "ᵻ" };
        let stem = |s: &str| self.get(s).cloned();
        if let Some(base) = w.strip_suffix("'s").or_else(|| w.strip_suffix('s')) {
            let found = stem(base).or_else(|| w.strip_suffix("es").and_then(stem));
            if let Some(p) = found {
                let end = match p.chars().next_back() {
                    Some(c) if "ptkfθ".contains(c) => "s".to_owned(),
                    Some(c) if "szʃʒʧʤ".contains(c) => format!("{schwa}z"),
                    _ => "z".to_owned(),
                };
                return Some(p + &end);
            }
        }
        if let Some(base) = w.strip_suffix("ed") {
            let found = stem(base).or_else(|| stem(&format!("{base}e")));
            if let Some(p) = found {
                let end = match p.chars().next_back() {
                    Some(c) if "pkfθʃsʧ".contains(c) => "t".to_owned(),
                    Some('t' | 'd') => format!("{schwa}d"),
                    _ => "d".to_owned(),
                };
                return Some(p + &end);
            }
        }
        if let Some(base) = w.strip_suffix("ing") {
            // "running" -> "run", "making" -> "make".
            let undoubled = base
                .char_indices()
                .next_back()
                .filter(|(i, c)| base[..*i].ends_with(*c))
                .map(|(i, _)| &base[..i]);
            let found = stem(base)
                .or_else(|| stem(&format!("{base}e")))
                .or_else(|| undoubled.and_then(stem));
            if let Some(p) = found {
                return Some(p + "ɪŋ");
            }
        }
        None
    }

    /// Letter names: "QUIC" as "Q U I C".
    fn spell(&self, word: &str) -> String {
        word.chars()
            .filter_map(|c| self.get(&c.to_uppercase().to_string()).cloned())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// A rough reading from the spelling, for names and made-up words.
    fn guess(&self, word: &str) -> String {
        let gb = self.british;
        let pairs: &[(&str, &str)] = &[
            ("sh", "ʃ"),
            ("ch", "ʧ"),
            ("th", "θ"),
            ("ph", "f"),
            ("ck", "k"),
            ("ng", "ŋ"),
            ("qu", "kw"),
            ("ee", if gb { "iː" } else { "i" }),
            ("ea", if gb { "iː" } else { "i" }),
            ("oo", if gb { "uː" } else { "u" }),
            ("ai", "A"),
            ("ay", "A"),
            ("oa", if gb { "Q" } else { "O" }),
            ("ou", "W"),
            ("ow", "W"),
            ("oi", "Y"),
            ("oy", "Y"),
            ("er", if gb { "ə" } else { "əɹ" }),
            ("ar", if gb { "ɑː" } else { "ɑɹ" }),
            ("or", if gb { "ɔː" } else { "ɔɹ" }),
        ];
        let single = |c: char, last: bool| -> &'static str {
            match c {
                'a' => "æ",
                'b' => "b",
                'c' | 'k' | 'q' => "k",
                'd' => "d",
                'e' if last => "",
                'e' => "ɛ",
                'f' => "f",
                'g' => "ɡ",
                'h' => "h",
                'i' => "ɪ",
                'j' => "ʤ",
                'l' => "l",
                'm' => "m",
                'n' => "n",
                'o' if gb => "ɒ",
                'o' => "ɑ",
                'p' => "p",
                'r' => "ɹ",
                's' => "s",
                't' => "t",
                'u' => "ʌ",
                'v' => "v",
                'w' => "w",
                'x' => "ks",
                'y' if last => "i",
                'y' => "j",
                'z' => "z",
                _ => "",
            }
        };
        let mut out = String::new();
        let mut rest = word;
        while let Some(c) = rest.chars().next() {
            if let Some((from, to)) = pairs.iter().find(|(from, _)| rest.starts_with(from)) {
                out.push_str(to);
                rest = &rest[from.len()..];
            } else {
                rest = &rest[c.len_utf8()..];
                out.push_str(single(c, rest.is_empty() && word.chars().count() > 2));
            }
        }
        // Stress the first vowel, as most short English words do.
        match out.find(|c| "æɛɪɒɑʌiuəɔAOQWY".contains(c)) {
            Some(i) => format!("{}ˈ{}", &out[..i], &out[i..]),
            None => out,
        }
    }
}

enum Token {
    Word(String),
    /// A pause: one of `.,!?;:`.
    Punct(char),
}

/// Words and pauses. Numbers and a few symbols become words; identifiers split at case
/// changes and separators ("readFile" -> "read File", "a_b" -> "a b").
fn tokens(text: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let word = |out: &mut Vec<Token>, w: &str| {
        if !w.is_empty() {
            out.push(Token::Word(w.to_owned()));
        }
    };
    while i < chars.len() {
        let c = chars[i];
        if c.is_alphabetic() {
            let start = i;
            while i < chars.len() {
                let c = chars[i];
                let inner_apostrophe = (c == '\'' || c == '’')
                    && i > start
                    && chars.get(i + 1).is_some_and(|n| n.is_alphabetic());
                let camel = i > start && c.is_uppercase() && chars[i - 1].is_lowercase();
                if !(c.is_alphabetic() || inner_apostrophe) || camel {
                    break;
                }
                i += 1;
            }
            let w: String = chars[start..i].iter().collect();
            word(&mut out, &w.replace('’', "'"));
        } else if c.is_ascii_digit() {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_digit()
                    || (matches!(chars[i], '.' | ',')
                        && chars.get(i + 1).is_some_and(char::is_ascii_digit)))
            {
                i += 1;
            }
            let n: String = chars[start..i].iter().filter(|c| **c != ',').collect();
            for w in number(&n).split(' ') {
                word(&mut out, w);
            }
        } else {
            match c {
                '.' | ',' | '!' | '?' | ';' | ':' => out.push(Token::Punct(c)),
                '\n' => out.push(Token::Punct('.')),
                '—' | '–' | '(' | ')' => out.push(Token::Punct(',')),
                '%' => word(&mut out, "percent"),
                '&' => word(&mut out, "and"),
                '+' => word(&mut out, "plus"),
                '=' => word(&mut out, "equals"),
                '@' => word(&mut out, "at"),
                _ => {}
            }
            i += 1;
        }
    }
    out
}

/// "42" -> "forty two", "3.14" -> "three point one four". Long digit runs are read digit by
/// digit.
fn number(n: &str) -> String {
    const ONES: [&str; 20] = [
        "zero",
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
    ];
    const TENS: [&str; 10] = [
        "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
    ];
    let digits = |s: &str| -> String {
        s.bytes()
            .filter(u8::is_ascii_digit)
            .map(|b| ONES[usize::from(b - b'0')])
            .collect::<Vec<_>>()
            .join(" ")
    };
    fn below_thousand(n: u64, out: &mut Vec<&'static str>) {
        if n >= 100 {
            out.push(ONES[(n / 100) as usize]);
            out.push("hundred");
            if !n.is_multiple_of(100) {
                out.push("and");
            }
        }
        let r = n % 100;
        if r >= 20 {
            out.push(TENS[(r / 10) as usize]);
            if !r.is_multiple_of(10) {
                out.push(ONES[(r % 10) as usize]);
            }
        } else if r > 0 || n == 0 {
            out.push(ONES[r as usize]);
        }
    }
    let (whole, fraction) = n.split_once('.').unwrap_or((n, ""));
    let mut words = match whole.parse::<u64>() {
        Ok(v) if whole.len() <= 12 && !(whole.len() > 1 && whole.starts_with('0')) => {
            let mut out = Vec::new();
            for (scale, name) in [
                (1_000_000_000, "billion"),
                (1_000_000, "million"),
                (1_000, "thousand"),
            ] {
                let part = v / scale % 1000;
                if part > 0 {
                    below_thousand(part, &mut out);
                    out.push(name);
                }
            }
            if v % 1000 > 0 || v == 0 {
                below_thousand(v % 1000, &mut out);
            }
            out.join(" ")
        }
        _ => digits(whole),
    };
    if !fraction.is_empty() {
        words = format!("{words} point {}", digits(fraction));
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lex() -> Lexicon {
        Lexicon::from_pairs(
            &[
                ("the", "ðə"),
                ("test", "tˈɛst"),
                ("pass", "pˈɑːs"),
                ("run", "ɹˈʌn"),
                ("make", "mˈAk"),
                ("Q", "kjˈuː"),
                ("U", "jˈuː"),
                ("two", "tˈuː"),
                ("forty", "fˈɔːti"),
                ("point", "pˈYnt"),
                ("five", "fˈIv"),
                ("read", "ɹˈiːd"),
                ("file", "fˈIl"),
            ],
            true,
        )
    }

    #[test]
    fn numbers_read_as_words() {
        assert_eq!(number("42"), "forty two");
        assert_eq!(number("0"), "zero");
        assert_eq!(number("105"), "one hundred and five");
        assert_eq!(
            number("7878"),
            "seven thousand eight hundred and seventy eight"
        );
        assert_eq!(number("3.14"), "three point one four");
        assert_eq!(number("007"), "zero zero seven");
        assert_eq!(number("2000000"), "two million");
    }

    #[test]
    fn words_stems_spelling_and_pauses() {
        let l = lex();
        assert_eq!(l.phonemes("The tests pass."), "ðə tˈɛsts pˈɑːs.");
        assert_eq!(
            l.phonemes("passes, tested; running making"),
            "pˈɑːsɪz, tˈɛstɪd; ɹˈʌnɪŋ mˈAkɪŋ"
        );
        // An unknown abbreviation is spelt; unknown letters are dropped.
        assert_eq!(l.phonemes("QU"), "kjˈuː jˈuː");
        // Identifiers split; numbers become words; no pause before the first word.
        assert_eq!(
            l.phonemes("...readFile 42.5"),
            "ɹˈiːd fˈIl fˈɔːti tˈuː pˈYnt fˈIv"
        );
        // A made-up word gets a rough reading with one stress.
        assert_eq!(l.phonemes("bunshn"), "bˈʌnʃn");
    }
}
