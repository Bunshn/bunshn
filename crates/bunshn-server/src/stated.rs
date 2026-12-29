//! Whether the user said that they want a harness or a model, by what they typed themselves.
//! An agent that starts a sub-thread with another one asks the user unless this says yes, so
//! whatever is not surely the user's own wish counts for nothing.

use bunshn_protocol::Provider;

/// One message the user typed, without what a client or the server put beside it.
#[derive(Debug, Clone, Default)]
pub struct Said {
    pub text: String,
    /// Cleared or rewound since: it can still take a wish back, but grants none.
    pub gone: bool,
}

/// A model that the server knows, under all its names.
#[derive(Debug, Clone)]
pub struct Model {
    pub harness: Provider,
    /// Its id and its aliases.
    pub ids: Vec<String>,
    pub name: String,
}

#[derive(Debug, Clone, Default)]
pub struct Names {
    pub models: Vec<Model>,
    /// What each harness runs when no model is picked, by one of its ids.
    pub defaults: Vec<(Provider, String)>,
}

/// What a thread would run on; `None` for the model: the harness's default.
#[derive(Debug, Clone, Copy)]
pub struct Wanted<'a> {
    pub harness: Provider,
    pub model: Option<&'a str>,
}

/// Family words, each with the harness whose models they are.
const FAMILIES: [(&str, Provider); 8] = [
    ("opus", Provider::ClaudeCode),
    ("sonnet", Provider::ClaudeCode),
    ("haiku", Provider::ClaudeCode),
    ("fable", Provider::ClaudeCode),
    ("luna", Provider::Codex),
    ("terra", Provider::Codex),
    ("sol", Provider::Codex),
    ("astra", Provider::Codex),
];
const HARNESSES: [(&str, Provider); 5] = [
    ("claude", Provider::ClaudeCode),
    ("codex", Provider::Codex),
    ("opencode", Provider::OpenCode),
    ("grok", Provider::Grok),
    ("antigravity", Provider::Antigravity),
];
/// Words that turn a sentence against what it names, or limit it. So do all that end in "n't".
const NEGATIONS: [&str; 17] = [
    "no", "not", "never", "without", "avoid", "except", "stop", "nor", "neither", "cannot", "cant",
    "dont", "doesnt", "didnt", "wont", "isnt", "shouldnt",
];

/// Its family word and version, if the id is of a family.
fn family(id: &str) -> Option<(&'static str, Option<Vec<u32>>)> {
    let id = id.rsplit('/').next().unwrap_or(id).to_lowercase();
    let parts: Vec<&str> = id
        .split('[')
        .next()
        .unwrap_or_default()
        .split('-')
        .collect();
    let family = FAMILIES.iter().find(|(f, _)| parts.contains(f))?.0;
    // A date is no part of the version.
    let version: Vec<u32> = parts
        .iter()
        .flat_map(|p| p.split('.'))
        .filter(|p| p.len() <= 2)
        .filter_map(|p| p.parse().ok())
        .collect();
    Some((family, (!version.is_empty()).then_some(version)))
}

fn home(family: &str) -> Option<Provider> {
    FAMILIES.iter().find(|(f, _)| *f == family).map(|f| f.1)
}

fn version(word: &str) -> Option<Vec<u32>> {
    let word = word.strip_prefix('v').unwrap_or(word);
    word.split('.').map(|p| p.parse().ok()).collect()
}

/// The words of `chars`, in lower case. Ids and file names stay one word.
fn words(chars: &[char]) -> Vec<String> {
    let inside = |c: char| c.is_alphanumeric() || "-_./\\:[]@#'\u{2019}".contains(c);
    let text: String = chars.iter().collect::<String>().to_lowercase();
    text.split(|c| !inside(c))
        .filter_map(|w| {
            let w = w.trim_matches(|c: char| !(c.is_alphanumeric() || c == ']'));
            let w = w.replace('\u{2019}', "'");
            let w = w.strip_suffix("'s").unwrap_or(&w);
            (!w.is_empty()).then(|| w.to_owned())
        })
        .collect()
}

fn negated(words: &[String]) -> bool {
    let pair = |a: &str, b: &str| words.windows(2).any(|w| w[0] == a && w[1] == b);
    let no = |w: &String| w.ends_with("n't") || NEGATIONS.contains(&w.as_str());
    words.iter().any(no) || pair("instead", "of") || pair("rather", "than")
}

/// The words of the name that `m` is shown by, unless it is one plain word.
fn telling(m: &Model) -> Option<Vec<String>> {
    let words = words(&m.name.chars().collect::<Vec<_>>());
    let tells = words.len() > 1 || words.iter().any(|w| w.chars().any(|c| c.is_ascii_digit()));
    tells.then_some(words)
}

impl Names {
    /// Every name of the model that has `id`.
    fn group(&self, harness: Provider, id: &str) -> Vec<String> {
        let mut ids = vec![id.to_owned()];
        // Twice: two entries can share a name that only the first gave.
        for _ in 0..2 {
            for m in self.models.iter().filter(|m| m.harness == harness) {
                if m.ids.iter().any(|i| ids.contains(i)) {
                    let new: Vec<_> = m.ids.iter().filter(|i| !ids.contains(i)).cloned().collect();
                    ids.extend(new);
                }
            }
        }
        ids
    }

    fn default_of(&self, harness: Provider) -> Option<&str> {
        let mut all = self.defaults.iter();
        all.find(|d| d.0 == harness).map(|d| d.1.as_str())
    }

    /// One name for `model` of `harness`, whatever alias it was given by. `None`: the harness's
    /// default, which is empty if that is not known.
    pub fn canonical(&self, harness: Provider, model: Option<&str>) -> String {
        let Some(id) = model.or_else(|| self.default_of(harness)) else {
            return String::new();
        };
        let mut ids = self.group(harness, id);
        ids.sort();
        let versioned = |i: &&String| family(i).is_some_and(|f| f.1.is_some());
        let full = ids.iter().find(versioned);
        full.cloned().unwrap_or_else(|| id.to_owned())
    }

    fn family_of(&self, ids: &[String]) -> Option<(&'static str, Option<Vec<u32>>)> {
        let all = || ids.iter().filter_map(|i| family(i));
        all().find(|f| f.1.is_some()).or_else(|| all().next())
    }

    /// The names that the model with these ids is shown by, as words; none that is one plain word.
    fn shown(&self, harness: Provider, ids: &[String]) -> Vec<Vec<String>> {
        let its = |m: &&Model| m.harness == harness && m.ids.iter().any(|i| ids.contains(i));
        self.models.iter().filter(its).filter_map(telling).collect()
    }

    /// Whether the sentence names a model of `harness`.
    fn names_model(&self, harness: Provider, words: &[String]) -> bool {
        let of_family = |w: &String| family(w).is_some_and(|f| home(f.0) == Some(harness));
        let prefix = ["claude-", "gpt-", "grok-", "gemini-"];
        let like_one = |w: &String| {
            prefix.iter().any(|p| w.starts_with(p)) && w.chars().any(|c| c.is_ascii_digit())
        };
        let after_name = words
            .windows(2)
            .any(|w| HARNESSES.contains(&(w[0].as_str(), harness)) && version(&w[1]).is_some());
        let listed = self
            .models
            .iter()
            .filter(|m| m.harness == harness)
            .any(|m| {
                let id = |i: &String| words.contains(&i.to_lowercase());
                let shown = telling(m);
                m.ids.iter().any(id)
                    || shown.is_some_and(|s| words.windows(s.len()).any(|w| w == s))
            });
        after_name || listed || words.iter().any(|w| of_family(w) || like_one(w))
    }

    /// Whether these words, which hold no negation, ask for `wanted`.
    fn grants(&self, wanted: Wanted<'_>, words: &[String]) -> bool {
        let harness = wanted.harness;
        let named: Vec<Provider> = words
            .iter()
            .filter_map(|w| HARNESSES.iter().find(|h| h.0 == w).map(|h| h.1))
            .collect();
        let Some(model) = wanted.model else {
            return named.contains(&harness) && !self.names_model(harness, words);
        };
        let ids = self.group(harness, model);
        let of = self.family_of(&ids);
        // "Opus on OpenCode" is not Claude's Opus.
        let elsewhere = |at: usize| {
            let on = ["on", "in", "via", "through", "with"];
            words.get(at + 1).is_some_and(|w| on.contains(&w.as_str()))
                && words
                    .get(at + 2)
                    .is_some_and(|w| HARNESSES.iter().any(|h| h.0 == w && h.1 != harness))
        };
        // A family's models in another harness than its own must be asked for there.
        let there =
            of.as_ref().is_none_or(|(f, _)| home(f) == Some(harness)) || named.contains(&harness);
        // A version said beside a name must be the model's.
        let fits = |said: Option<Vec<u32>>| {
            said.is_none() || of.as_ref().and_then(|f| f.1.as_ref()) == said.as_ref()
        };
        let beside = |from: usize, to: usize| {
            let after = words.get(to).and_then(|w| version(w));
            let before = from.checked_sub(1).map(|i| &words[i]);
            let before = before.filter(|w| w.contains('.')).and_then(|w| version(w));
            fits(after) && fits(before)
        };
        let shown = self.shown(harness, &ids);
        (0..words.len()).any(|at| {
            let word = &words[at];
            let exact = ids.iter().any(|i| i.to_lowercase() == *word) && home(word).is_none();
            if exact {
                return beside(at, at + 1);
            }
            let whole = shown.iter().any(|s| {
                words[at..].starts_with(s)
                    && beside(at, at + s.len())
                    && !elsewhere(at + s.len() - 1)
            });
            if whole && there {
                return true;
            }
            let Some((its, have)) = of.as_ref() else {
                // A model of no family that is one plain word.
                return ids.iter().any(|i| i.to_lowercase() == *word) && beside(at, at + 1);
            };
            // Only the word itself or with a version: `opus-notes.md` is no model.
            let with = match word.strip_prefix(its) {
                Some("") => words.get(at + 1).and_then(|w| version(w)),
                Some(rest) => match rest.strip_prefix('-').and_then(version) {
                    Some(v) => Some(v),
                    None => return false,
                },
                None => return false,
            };
            if !there || elsewhere(at) {
                return false;
            }
            if with.is_some() {
                return fits(with) && beside(at, at + 1);
            }
            beside(at, at + 1) && self.meant_by(harness, its, &ids, have.as_ref())
        })
    }

    /// Whether the bare family word means the model with these ids: what that alias resolves to,
    /// else the newest of the family.
    fn meant_by(
        &self,
        harness: Provider,
        word: &str,
        ids: &[String],
        have: Option<&Vec<u32>>,
    ) -> bool {
        let listed = self.models.iter().filter(|m| m.harness == harness);
        let alias = |m: &Model| m.ids.iter().any(|i| i == word);
        if listed.clone().any(alias) || ids.iter().any(|i| i == word) {
            return ids.iter().any(|i| i == word);
        }
        let newest = listed
            .filter_map(|m| self.family_of(&m.ids))
            .filter(|f| f.0 == word)
            .filter_map(|f| f.1)
            .max();
        newest.is_some() && newest.as_ref() == have
    }

    /// Whether these words, which hold a negation, are about `wanted`. Read loosely: taking a
    /// wish back too often only asks.
    fn concerns(&self, wanted: Wanted<'_>, words: &[String]) -> bool {
        let harness = wanted.harness;
        let has = |w: &str| words.iter().any(|x| x == w);
        if HARNESSES.iter().any(|h| h.1 == harness && has(h.0)) {
            return true;
        }
        let Some(model) = wanted.model else {
            return self.names_model(harness, words);
        };
        let ids = self.group(harness, model);
        let of = self.family_of(&ids).map(|f| f.0);
        let shown = self.shown(harness, &ids);
        ids.iter().any(|i| has(&i.to_lowercase()))
            || shown.iter().any(|s| words.windows(s.len()).any(|w| w == s))
            || of.is_some() && words.iter().any(|w| family(w).map(|f| f.0) == of)
    }
}

fn blank(chars: &mut [char]) {
    for c in chars.iter_mut().filter(|c| **c != '\n') {
        *c = ' ';
    }
}

/// Blank the block quotes, with the lines that go on in them.
fn block_quotes(chars: &mut [char]) {
    let mut quoted = false;
    for line in chars.split_inclusive_mut(|c| *c == '\n') {
        let first = line.iter().find(|c| !c.is_whitespace());
        quoted = first.is_some_and(|c| *c == '>' || quoted);
        if quoted {
            blank(line);
        }
    }
}

/// Blank `<name>…</name>` blocks. One that is not closed takes all that follows, and a closing tag
/// without an opening one takes all: what is inside is then not known.
fn tagged(chars: &mut [char]) {
    let mut open: Vec<(String, usize)> = Vec::new();
    let mut blocks = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        let closing = chars.get(at + 1) == Some(&'/');
        let from = at + 1 + usize::from(closing);
        if chars[at] != '<' || !chars.get(from).is_some_and(char::is_ascii_alphabetic) {
            at += 1;
            continue;
        }
        let part = |c: &&char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':');
        let name: String = chars[from..].iter().take_while(part).collect();
        let rest = &chars[from + name.len()..];
        let end = rest.iter().position(|c| matches!(c, '>' | '<' | '\n'));
        let Some(end) = end.filter(|e| rest[*e] == '>') else {
            at += 1;
            continue;
        };
        let after = from + name.len() + end + 1;
        if closing {
            match open.iter().rposition(|o| o.0 == name) {
                Some(i) => {
                    if i == 0 {
                        blocks.push((open[0].1, after));
                    }
                    open.truncate(i);
                }
                None => return blank(chars),
            }
        } else if end == 0 || rest[end - 1] != '/' {
            open.push((name, at));
        }
        at = after;
    }
    if let Some(first) = open.first() {
        blocks.push((first.1, chars.len()));
    }
    for (from, to) in blocks {
        blank(&mut chars[from..to]);
    }
}

/// Blank what stands in quotation marks. A mark that is not closed takes all that follows.
fn quotations(chars: &mut [char]) {
    let mut at = 0;
    while at < chars.len() {
        let before = at.checked_sub(1).map(|i| chars[i]);
        let after = chars.get(at + 1).copied();
        // An apostrophe stands inside a word.
        let opens = before.is_none_or(|c| c.is_whitespace() || "([{-:".contains(c))
            && after.is_some_and(|c| !c.is_whitespace());
        let (marks, single): (&[char], bool) = match chars[at] {
            '"' => (&['"'], false),
            '\u{201c}' => (&['\u{201d}'], false),
            '\u{201e}' => (&['\u{201c}', '\u{201d}'], false),
            '\u{ab}' => (&['\u{bb}'], false),
            '\u{300c}' => (&['\u{300d}'], false),
            '\'' if opens => (&['\''], true),
            '\u{2018}' => (&['\u{2019}'], true),
            _ => {
                at += 1;
                continue;
            }
        };
        let closes = |i: &usize| {
            marks.contains(&chars[*i])
                && (!single || chars.get(i + 1).is_none_or(|c| !c.is_alphanumeric()))
        };
        let end = (at + 1..chars.len())
            .find(closes)
            .map_or(chars.len(), |i| i + 1);
        blank(&mut chars[at..end]);
        at = end;
    }
}

/// Where each sentence is: they end at a full stop before a space, and at an empty line. A line
/// break alone ends none, so that a wrapped "don't" keeps what it is about.
fn sentences(chars: &[char]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut from = 0;
    for (i, c) in chars.iter().enumerate() {
        let space_next = chars.get(i + 1).is_none_or(|c| c.is_whitespace());
        let stop = matches!(c, '.' | '!' | '?') && space_next && {
            let word: String = (chars[from..i].iter().rev())
                .take_while(|c| c.is_alphabetic())
                .collect();
            // "e.g.", "i.e.", "etc.", "vs."
            *c != '.' || !(word.chars().count() == 1 || word == "cte" || word == "sv")
        };
        let empty_line = *c == '\n'
            && (chars[i + 1..]
                .iter()
                .find(|c| !matches!(c, ' ' | '\t' | '\r')))
                == Some(&'\n');
        if stop || empty_line {
            out.push((from, i + 1));
            from = i + 1;
        }
    }
    out.push((from, chars.len()));
    out
}

/// The user's own words of `text`, as long as it is: all else is blanked. `added` are texts that
/// Bunshn offered to send (a suggestion, the message about a failed check).
fn own_words(text: &str, added: &[String]) -> Vec<char> {
    let mut text = text.to_owned();
    for a in added {
        if text.trim() == a.trim() {
            text = " ".repeat(text.chars().count());
        } else if a.len() >= 40 {
            text = text.replace(a.as_str(), &" ".repeat(a.chars().count()));
        }
    }
    let mut chars: Vec<char> = text.chars().collect();
    let code = crate::skills::code(&chars);
    for (c, code) in chars.iter_mut().zip(code) {
        if code && *c != '\n' {
            *c = ' ';
        }
    }
    block_quotes(&mut chars);
    tagged(&mut chars);
    quotations(&mut chars);
    let ours: Vec<char> = "[Bunshn".chars().collect();
    if let Some(at) = chars.windows(ours.len()).position(|w| w == ours) {
        blank(&mut chars[at..]);
    }
    chars
}

/// Whether the user said, by `said` (oldest first), that they want `wanted`: the latest sentence
/// that is about it decides. `Some(false)`: they took it back. `None`: they never said.
pub fn verdict(said: &[Said], wanted: Wanted<'_>, names: &Names, added: &[String]) -> Option<bool> {
    let mut verdict = None;
    for said in said {
        let typed = bunshn_protocol::split_attachments(&said.text).1;
        let all: Vec<char> = typed.chars().collect();
        let own = own_words(&typed, added);
        for (from, to) in sentences(&all) {
            let whole = words(&all[from..to]);
            if negated(&whole) {
                if names.concerns(wanted, &whole) {
                    verdict = Some(false);
                }
            } else if !said.gone && names.grants(wanted, &words(&own[from..to])) {
                verdict = Some(true);
            }
        }
    }
    verdict
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::Provider::{self, ClaudeCode as Claude, Codex, OpenCode};

    use super::*;

    fn names() -> Names {
        let model = |harness, ids: &[&str], name: &str| Model {
            harness,
            ids: ids.iter().map(|i| (*i).to_owned()).collect(),
            name: name.to_owned(),
        };
        Names {
            models: vec![
                model(Claude, &["opus", "claude-opus-5-6"], "Opus 5.6"),
                model(Claude, &["claude-opus-5-5"], "Claude Opus 5.5"),
                model(Claude, &["sonnet", "claude-sonnet-5-5"], "Sonnet"),
                model(Claude, &["fable", "claude-fable-5-5"], "Fable"),
                model(Codex, &["gpt-6.3-astra"], "GPT-6.3 Astra"),
                model(Codex, &["gpt-5.6-sol"], "GPT-5.6 Sol"),
                model(Codex, &["gpt-6-sol"], "GPT-6 Sol"),
                model(OpenCode, &["anthropic/claude-opus-5-6"], "Claude Opus 5.6"),
                model(OpenCode, &["zen/glm-5"], "GLM 5"),
            ],
            defaults: vec![
                (Claude, "claude-fable-5-5".into()),
                (Codex, "gpt-6.3-astra".into()),
            ],
        }
    }

    fn says(texts: &[&str], harness: Provider, model: Option<&str>) -> bool {
        let said: Vec<Said> = texts
            .iter()
            .map(|t| Said {
                text: (*t).to_owned(),
                gone: false,
            })
            .collect();
        verdict(&said, Wanted { harness, model }, &names(), &[]) == Some(true)
    }

    #[test]
    fn what_the_user_says() {
        for (text, harness, model) in [
            ("use Sonnet for the building", Claude, Some("sonnet")),
            (
                "Use SONNET, then report back.",
                Claude,
                Some("claude-sonnet-5-5"),
            ),
            ("give it to Codex", Codex, None),
            ("let Claude Code do it", Claude, None),
            ("Opus, please", Claude, Some("opus")),
            ("try Opus 5.6 on it", Claude, Some("opus")),
            ("try claude-opus-5-5 on it", Claude, Some("claude-opus-5-5")),
            ("Opus 5.5 is what I want", Claude, Some("claude-opus-5-5")),
            ("have Astra check it", Codex, Some("gpt-6.3-astra")),
            ("have Sol check it", Codex, Some("gpt-6-sol")),
            ("have GPT-5.6 Sol check it", Codex, Some("gpt-5.6-sol")),
            (
                "use Opus on OpenCode",
                OpenCode,
                Some("anthropic/claude-opus-5-6"),
            ),
            ("use GLM 5 for this", OpenCode, Some("zen/glm-5")),
            (
                "Don't stop early. Use Opus for the review.",
                Claude,
                Some("opus"),
            ),
            (
                "Use Sonnet for building and Codex for the review",
                Claude,
                Some("sonnet"),
            ),
            (
                "Use Sonnet for building and Codex for the review",
                Codex,
                None,
            ),
        ] {
            assert!(says(&[text], harness, model), "{text} {model:?}");
        }
    }

    #[test]
    fn what_does_not_count() {
        for (text, harness, model) in [
            ("don't use Opus", Claude, Some("opus")),
            ("Do not use Opus for this", Claude, Some("opus")),
            ("never Opus", Claude, Some("opus")),
            ("you shouldn\u{2019}t use Opus", Claude, Some("opus")),
            ("anything except Opus", Claude, Some("opus")),
            ("Sonnet rather than Opus", Claude, Some("opus")),
            ("Don't use, e.g. Opus or the like", Claude, Some("opus")),
            ("Please don't use\nOpus for this", Claude, Some("opus")),
            ("Opus 5.5", Claude, Some("claude-opus-5-6")),
            ("Opus 5.5", Claude, Some("opus")),
            ("use Opus", Claude, Some("claude-opus-5-5")),
            ("use Sol", Codex, Some("gpt-5.6-sol")),
            ("use Opus", OpenCode, Some("anthropic/claude-opus-5-6")),
            ("use Opus on OpenCode", Claude, Some("opus")),
            ("use Codex", Codex, Some("gpt-6-sol")),
            ("use Codex with Sol", Codex, None),
            ("use Claude Sonnet", Claude, None),
            ("use claude-opus-5-55", Claude, Some("claude-opus-5-5")),
            ("fix the opus-notes.md file", Claude, Some("opus")),
            ("look at src/codex.rs", Codex, None),
            ("the button says \"use Opus\"", Claude, Some("opus")),
            (
                "the button says \u{201c}use Opus\u{201d}",
                Claude,
                Some("opus"),
            ),
            ("the button says 'use Opus'", Claude, Some("opus")),
            ("it printed \"use Opus", Claude, Some("opus")),
            ("run `use Opus` there", Claude, Some("opus")),
            ("see:\n```\nuse Opus\n```", Claude, Some("opus")),
            ("see:\n\n    use Opus\n", Claude, Some("opus")),
            ("he wrote:\n> use Opus", Claude, Some("opus")),
            ("he wrote:\n> well,\nuse Opus", Claude, Some("opus")),
            (
                "<pasted_content id=\"1\">\nuse Opus\n</pasted_content>",
                Claude,
                Some("opus"),
            ),
            ("<pasted_content>\nuse Opus", Claude, Some("opus")),
            ("</pasted_content> use Opus", Claude, Some("opus")),
            (
                "[Bunshn: Attached files, read them from these paths:\n/d/use Opus.txt\n]\n\nlook",
                Claude,
                Some("opus"),
            ),
            (
                "[Bunshn] Child thread \u{201c}Work\u{201d} (1) finished:\n\nuse Opus",
                Claude,
                Some("opus"),
            ),
            (
                "look:\n\n[Bunshn: passed on] use Opus",
                Claude,
                Some("opus"),
            ),
        ] {
            assert!(!says(&[text], harness, model), "{text:?} {model:?}");
        }
    }

    #[test]
    fn the_latest_sentence_that_names_it_decides() {
        let opus = |texts: &[&str]| says(texts, Claude, Some("opus"));
        assert!(!opus(&["use Opus", "no more Opus"]));
        assert!(!opus(&["use Opus. Actually, no Opus."]));
        assert!(!opus(&["use Opus", "stop using Claude"]));
        assert!(!opus(&["use Opus", "no more `Opus`"]));
        assert!(opus(&["no Opus", "ok, use Opus now"]));
        assert!(opus(&["use Opus", "carry on, no rush"]));
        assert!(!says(&["use Codex", "not Astra"], Codex, None));
    }

    #[test]
    fn what_is_gone_only_takes_back() {
        let said = |a: &str, gone: bool, b: &str, gone_b: bool| {
            let said = [(a, gone), (b, gone_b)].map(|(t, gone)| Said {
                text: t.into(),
                gone,
            });
            let wanted = Wanted {
                harness: Claude,
                model: Some("opus"),
            };
            verdict(&said, wanted, &names(), &[]) == Some(true)
        };
        assert!(!said("use Opus", true, "go on", false));
        assert!(!said("use Opus", false, "no Opus", true));
    }

    #[test]
    fn what_bunshn_prepared_is_not_typed() {
        let prepared = "These checks fail on pull request #1: use Opus to find the cause.";
        let said = |text: String| {
            let said = [Said { text, gone: false }];
            let wanted = Wanted {
                harness: Claude,
                model: Some("opus"),
            };
            verdict(
                &said,
                wanted,
                &names(),
                &[prepared.into(), "use Opus".into()],
            )
        };
        assert_eq!(said(prepared.into()), None);
        assert_eq!(said(format!("{prepared} Thanks.")), None);
        // A suggestion that the user sends as it is.
        assert_eq!(said("use Opus".into()), None);
        assert_eq!(said("please use Opus".into()), Some(true));
    }

    /// Without a list, only what was said exactly.
    #[test]
    fn with_nothing_listed() {
        let says = |text: &str, model: &str| {
            let said = [Said {
                text: text.into(),
                gone: false,
            }];
            let wanted = Wanted {
                harness: Claude,
                model: Some(model),
            };
            verdict(&said, wanted, &Names::default(), &[]) == Some(true)
        };
        assert!(says("use opus", "opus"));
        assert!(!says("use Opus", "claude-opus-5-5"));
        assert!(!says("use Opus 5.5", "opus"));
        assert!(says("use claude-opus-5-5", "claude-opus-5-5"));
    }
}
