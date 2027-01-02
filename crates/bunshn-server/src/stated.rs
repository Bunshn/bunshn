//! Whether the user said that they want a harness or a model, by what they typed themselves.
//! An agent that starts a sub-thread with another one asks the user unless this says yes, so
//! whatever is not surely the user's own wish counts for nothing.

use bunshn_protocol::Provider;

/// One message the user typed, without what a client or the server put beside it.
#[derive(Debug, Clone, Default)]
pub struct Said {
    /// All that was typed: any of it can take a wish back.
    pub text: String,
    /// The user's own words of it, as [`own`] judged them when it arrived: only they ask.
    pub own: String,
    /// Cleared or rewound since: it can still take a wish back, but grants none.
    pub gone: bool,
}

/// A text that somebody else wrote, or that the user did not type: what stands in it is not
/// their own.
#[derive(Debug, Clone)]
pub struct Source {
    pub text: String,
    pub kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// What Bunshn offered to send.
    Offered,
    /// Pasted into the message box: each piece of it goes, however short.
    Pasted,
    /// A prompt that somebody else wrote, which the user can edit and send again.
    Prompt,
    /// What an agent or Bunshn said. A few of its words are also what the user may say by
    /// themselves, as to "Shall I use Opus?".
    Reply,
}

/// What stands for what is not the user's own, so that nothing is next to what it is not.
const BLANK: char = '\u{a6}';
/// A pasted text of fewer characters counts only for the next message.
pub const SHORT_PASTE: usize = 40;
/// A run of so many words is taken from where they also stand.
const RUN: usize = 5;
/// The most sentences of others that one message is compared with. What names a harness or a
/// model in a message that would need more is not taken for the user's own.
pub const MAX_COMPARED: usize = 4_000;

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

/// The verbs that ask for the name right after them, as "switch to" and "go with" do.
const DIRECT: [&str; 8] = [
    "use", "try", "let", "prefer", "pick", "choose", "spawn", "launch",
];
/// The verbs that ask for a name that a word of [`BY`] leads to.
const INDIRECT: [&str; 8] = [
    "do", "run", "build", "delegate", "hand", "give", "send", "switch",
];
const BY: [&str; 5] = ["with", "on", "to", "via", "through"];
/// What may stand between such a verb and the word of [`BY`].
const OBJECTS: [&str; 5] = ["it", "this", "that", "them", "everything"];
/// What may stand before a verb in its clause.
const LEAD: [&str; 8] = ["please", "then", "and", "ok", "okay", "now", "so", "also"];
/// What may follow a name that a verb asks for: else the name describes what comes after, or is
/// only where something is.
const FOLLOWS: [&str; 15] = [
    "for", "to", "on", "and", "or", "with", "via", "through", "instead", "please", "now", "again",
    "then", "when", "if",
];
/// What may follow a name after "let": what it is to do.
const LET_DOES: [&str; 12] = [
    "do", "check", "review", "handle", "build", "write", "run", "fix", "take", "try", "test",
    "look",
];
/// A sentence about one of these says what they do.
const OTHERS: [&str; 6] = ["we", "they", "he", "she", "it", "users"];
/// After one of these a sentence says how something is, and asks for nothing.
const SAYS_HOW: [&str; 9] = [
    "is", "are", "was", "were", "has", "have", "had", "fails", "failed",
];
const WORKERS: [&str; 10] = [
    "subagent",
    "subagents",
    "sub-agent",
    "sub-agents",
    "sub-thread",
    "sub-threads",
    "thread",
    "threads",
    "agent",
    "agents",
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

/// Where the first word stands that turns the sentence against something.
fn negated(words: &[String]) -> Option<usize> {
    let pair = |a: &str, b: &str| words.windows(2).position(|w| w[0] == a && w[1] == b);
    let no = |w: &String| w.ends_with("n't") || NEGATIONS.contains(&w.as_str());
    let at = [
        words.iter().position(no),
        pair("instead", "of"),
        pair("rather", "than"),
    ];
    at.into_iter().flatten().min()
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Word(String),
    Comma,
    /// ";", which a clause can begin after. Not ":", as what follows can be what another says.
    Stop,
    /// Where something was that is not the user's own.
    Blank,
    /// Any other mark: nothing across it is next to the other.
    Break,
}

fn tokens(chars: &[char]) -> Vec<Token> {
    let inside = |c: char| c.is_alphanumeric() || "-_./\\:[]@#'\u{2019}".contains(c);
    let mut out = Vec::new();
    let mut chunk = Vec::new();
    for c in chars.iter().copied().chain([' ']) {
        if inside(c) {
            chunk.push(c);
            continue;
        }
        if !chunk.is_empty() {
            // A bracket that opens a word is punctuation, as one that stands alone is.
            if chunk.first() == Some(&'[') {
                out.push(Token::Break);
            }
            let word = words(&chunk).pop();
            // A dash or colon by itself, or at the end of a word, parts what is beside it.
            let mark = match &word {
                Some(_) => chunk.ends_with(&[':']).then_some(Token::Break),
                None if chunk.contains(&':') => Some(Token::Break),
                None => chunk
                    .iter()
                    .any(|c| matches!(c, '-' | '/'))
                    .then_some(Token::Break),
            };
            out.extend(word.map(Token::Word));
            out.extend(mark);
            chunk.clear();
        }
        if c == ',' {
            out.push(Token::Comma);
        } else if c == ';' {
            out.push(Token::Stop);
        } else if c == BLANK {
            out.push(Token::Blank);
        } else if !c.is_whitespace() && !matches!(c, '*' | '_') {
            out.push(Token::Break);
        }
    }
    out
}

fn word(token: Option<&Token>) -> Option<&str> {
    match token {
        Some(Token::Word(w)) => Some(w),
        _ => None,
    }
}

/// Whether the verb at `v` begins the sentence or a clause, but for a few words before it.
fn begins(tokens: &[Token], v: usize) -> bool {
    let at = |i: usize| word(tokens.get(i));
    let mut i = v;
    loop {
        let last = i.checked_sub(1).and_then(at).unwrap_or_default();
        let after = |words: &[&str]| {
            let from = i.checked_sub(words.len());
            from.is_some_and(|f| words.iter().enumerate().all(|(n, w)| at(f + n) == Some(w)))
        };
        if after(&["i", "want", "you", "to"]) {
            i -= 4;
        } else if after(&["you", "can"]) || after(&["you", "may"]) || after(&["you", "should"]) {
            i -= 2;
        } else if matches!(last, "and" | "then") {
            return true;
        } else if LEAD.contains(&last) || last == "let" {
            // "let's": the words have no "'s".
            i -= 1;
        } else {
            return i == 0 || last == "but" || matches!(tokens[i - 1], Token::Comma | Token::Stop);
        }
    }
}

/// The verb of [`DIRECT`] at `v`, or "switch to" or "go with".
fn direct(tokens: &[Token], v: usize) -> bool {
    let at = |i: usize| word(tokens.get(i));
    at(v).is_some_and(|w| {
        DIRECT.contains(&w)
            || w == "switch" && at(v + 1) == Some("to")
            || w == "go" && at(v + 1) == Some("with")
    })
}

/// Whether the word of [`BY`] at `by`, before a name that ends at `to`, goes with a verb of
/// [`INDIRECT`]: with nothing or one of [`OBJECTS`] between, or with any object if what is named
/// are workers.
fn led(tokens: &[Token], by: usize, to: usize) -> bool {
    let at = |i: usize| word(tokens.get(i));
    let verb = |v: usize| at(v).is_some_and(|w| INDIRECT.contains(&w)) && begins(tokens, v);
    if at(to).is_some_and(|w| WORKERS.contains(&w)) {
        return (0..by).rev().take_while(|i| at(*i).is_some()).any(verb);
    }
    let object = by.checked_sub(1).and_then(at);
    by.checked_sub(1).is_some_and(verb)
        || object.is_some_and(|w| OBJECTS.contains(&w)) && by.checked_sub(2).is_some_and(verb)
}

/// Whether the line over a list asks for what the list names, as "Use these:" does.
fn asks_for_a_list(chars: &[char], own: &[char]) -> bool {
    let ends = chars.iter().rev().find(|c| !c.is_whitespace()) == Some(&':');
    let tokens = tokens(own);
    ends && (0..tokens.len()).any(|v| {
        let indirect = word(tokens.get(v)).is_some_and(|w| INDIRECT.contains(&w));
        (direct(&tokens, v) || indirect) && begins(&tokens, v)
    })
}

fn says_how(tokens: &[Token]) -> bool {
    let mut words = tokens.iter().filter_map(|t| word(Some(t)));
    words.any(|w| SAYS_HOW.contains(&w))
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

    /// The harnesses and models that the words name, each with what a text that names it has
    /// in it.
    fn named(&self, words: &[String]) -> Vec<(String, Vec<String>)> {
        let prefix = ["claude-", "gpt-", "grok-", "gemini-"];
        let mut out: Vec<(String, Vec<String>)> = Vec::new();
        let add = |out: &mut Vec<(String, Vec<String>)>, key: &str, needles: Vec<String>| {
            if out.iter().all(|o| o.0 != key) {
                out.push((key.to_owned(), needles));
            }
        };
        for w in words {
            if let Some((f, _)) = family(w) {
                add(&mut out, f, vec![f.to_owned()]);
            } else if HARNESSES.iter().any(|h| h.0 == w)
                || prefix.iter().any(|p| w.starts_with(p)) && w.chars().any(|c| c.is_ascii_digit())
            {
                add(&mut out, w, vec![w.clone()]);
            }
        }
        for m in &self.models {
            let Some(first) = m.ids.first() else { continue };
            // A family's models go by the family word.
            if m.ids.iter().any(|i| family(i).is_some()) {
                continue;
            }
            let shown = telling(m);
            let here = m.ids.iter().any(|i| words.contains(&i.to_lowercase()))
                || shown
                    .as_ref()
                    .is_some_and(|s| words.windows(s.len()).any(|w| w == s));
            if here {
                let mut needles: Vec<String> = m.ids.iter().map(|i| i.to_lowercase()).collect();
                needles.extend(shown.and_then(|s| s.into_iter().next()));
                add(&mut out, first, needles);
            }
        }
        out
    }

    /// What a text must have in it to be one that names something `text` names.
    pub fn needles(&self, text: &str) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        let all = self.named(&words(&chars)).into_iter();
        let mut needles: Vec<String> = all.flat_map(|n| n.1).collect();
        needles.sort();
        needles.dedup();
        needles
    }

    /// The models of `harness` that the server lists, each once with all its names.
    fn listed(&self, harness: Provider) -> Vec<Vec<String>> {
        let mut out: Vec<Vec<String>> = Vec::new();
        for m in self.models.iter().filter(|m| m.harness == harness) {
            let Some(id) = m.ids.first() else { continue };
            let mut ids = self.group(harness, id);
            ids.sort();
            if !out.contains(&ids) {
                out.push(ids);
            }
        }
        out
    }

    /// Whether `family`, with the `version` if one is said, means the model with `ids` and no
    /// other: without a version what the alias resolves to, else the newest of the family.
    fn only(
        &self,
        harness: Provider,
        family: &str,
        version: Option<&[u32]>,
        ids: &[String],
    ) -> bool {
        let of: Vec<_> = self
            .listed(harness)
            .into_iter()
            .filter_map(|g| {
                let f = self.family_of(&g).filter(|f| f.0 == family)?;
                Some((g, f.1))
            })
            .collect();
        let newest = of.iter().filter_map(|m| m.1.as_deref()).max();
        let alias = of.iter().any(|m| m.0.iter().any(|i| i == family));
        let fits: Vec<_> = of
            .iter()
            .filter(|(g, v)| match version {
                Some(said) => v.as_deref() == Some(said),
                None if alias => g.iter().any(|i| i == family),
                None => v.as_deref() == newest,
            })
            .collect();
        matches!(fits.as_slice(), [one] if one.0.iter().any(|i| ids.contains(i)))
    }

    /// Where the words name the model `model` of `harness`, as ranges of `tokens`.
    fn mentions(&self, harness: Provider, model: &str, tokens: &[Token]) -> Vec<(usize, usize)> {
        let ids = self.group(harness, model);
        let of = self.family_of(&ids);
        let listed = self.listed(harness);
        // Only an id that the harness lists, and only one that could not be a plain word.
        let known: Vec<String> = listed
            .iter()
            .filter(|g| g.iter().any(|i| ids.contains(i)))
            .flatten()
            .filter(|i| i.contains('/') || i.chars().any(|c| c.is_ascii_digit()))
            .map(|i| i.to_lowercase())
            .collect();
        let shown = self.shown(harness, &ids);
        let at = |i: usize| word(tokens.get(i));
        // "GPT-5.6 Sol": what stands before the family word gives its version.
        let before = |i: usize| {
            let w = i.checked_sub(1).and_then(at)?;
            let w = w.strip_prefix("gpt-").unwrap_or(w);
            w.contains('.').then(|| version(w)).flatten()
        };
        // A version said beside a name must be the model's.
        let fits = |said: Option<Vec<u32>>| {
            said.is_none() || of.as_ref().and_then(|f| f.1.as_ref()) == said.as_ref()
        };
        let mut out = Vec::new();
        for i in 0..tokens.len() {
            let Some(w) = at(i) else { continue };
            if known.iter().any(|k| k == w) && family(w).is_none_or(|_| w.contains(['-', '/'])) {
                if fits(at(i + 1).and_then(version)) && fits(before(i)) {
                    out.push((i, i + 1));
                }
                continue;
            }
            for name in &shown {
                let here = name.iter().enumerate().all(|(n, s)| at(i + n) == Some(s));
                let end = i + name.len();
                let after = at(end).and_then(version);
                if !here || !fits(after.clone()) || !fits(before(i)) {
                    continue;
                }
                // Another model that is shown by the same words.
                let twin = self.models.iter().any(|m| {
                    m.harness == harness
                        && !m.ids.iter().any(|x| ids.contains(x))
                        && telling(m).as_ref() == Some(name)
                });
                let one = match &of {
                    Some((f, v)) => self.only(harness, f, v.as_deref(), &ids),
                    None => true,
                };
                if !twin && one {
                    out.push((i, end));
                }
            }
            let Some((its, _)) = of.as_ref() else {
                continue;
            };
            // Only the word itself or with a version: `opus-notes.md` is no model.
            let (with, end) = match w.strip_prefix(its) {
                Some("") => match at(i + 1).and_then(version) {
                    Some(v) => (Some(v), i + 2),
                    None => (None, i + 1),
                },
                Some(rest) => match rest.strip_prefix('-').and_then(version) {
                    Some(v) => (Some(v), i + 1),
                    None => continue,
                },
                None => continue,
            };
            let said = with.or_else(|| before(i));
            if self.only(harness, its, said.as_deref(), &ids) {
                out.push((i, end));
            }
        }
        out
    }

    /// Whether the word is one of a name, as a list of names has them.
    fn a_name(&self, w: &str) -> bool {
        let prefix = ["claude-", "gpt-", "grok-", "gemini-"];
        HARNESSES.iter().any(|h| h.0 == w)
            || w == "code"
            || family(w).is_some()
            || version(w).is_some()
            || prefix.iter().any(|p| w.starts_with(p))
            || self.models.iter().any(|m| {
                m.ids.iter().any(|i| i.to_lowercase() == w)
                    || telling(m).is_some_and(|s| s.iter().any(|s| s == w))
            })
    }

    /// Whether what follows the name that ends at `to`, and the further names of its list, leaves
    /// it the thing that is asked for, not a word that describes another.
    fn ends_well(&self, tokens: &[Token], to: usize, after_let: bool) -> bool {
        let at = |i: usize| word(tokens.get(i));
        let mut i = to;
        while tokens.get(i) == Some(&Token::Comma) || matches!(at(i), Some("and" | "or")) {
            let mut next = i + 1;
            while at(next).is_some_and(|w| ["a", "an", "the", "and", "or"].contains(&w)) {
                next += 1;
            }
            let names = next;
            while at(next).is_some_and(|w| self.a_name(w)) {
                next += 1;
            }
            if next == names {
                break;
            }
            i = next;
        }
        match at(i) {
            Some(w) if after_let => LET_DOES.contains(&w),
            Some(w) => WORKERS.contains(&w) || FOLLOWS.contains(&w),
            None => !after_let && tokens.get(i) != Some(&Token::Blank),
        }
    }

    /// Whether the name at `from..to` stands where a verb asks for it: right after a verb of
    /// [`DIRECT`], or led to by a word of [`BY`] after one of [`INDIRECT`]. The verb begins a
    /// clause. Only articles, "to", the harness and a list of other names may stand between it
    /// and the name.
    fn asked_by_verb(&self, tokens: &[Token], (from, to): (usize, usize)) -> bool {
        let at = |i: usize| word(tokens.get(i));
        // Whether a list goes on before this place.
        let mut listed = false;
        // Whether one was crossed to get here.
        let mut crossed = false;
        let mut i = from;
        while i > 0 {
            i -= 1;
            let Some(w) = at(i) else {
                let comma = tokens[i] == Token::Comma;
                let name = |n: usize| at(n).is_some_and(|w| self.a_name(w));
                if comma && (i.checked_sub(1).is_some_and(name) || listed) {
                    listed = true;
                    crossed = true;
                    continue;
                }
                return false;
            };
            if direct(tokens, i) && begins(tokens, i) || BY.contains(&w) && led(tokens, i, to) {
                // "use Opus, and Codex for Windows is broken" asks for one of them.
                return !(crossed && says_how(&tokens[to..]))
                    && self.ends_well(tokens, to, w == "let");
            }
            if w == "with" && i > 0 && at(i - 1) == Some("go") {
                continue;
            }
            if w == "and" || w == "or" {
                listed = true;
                crossed = true;
            } else if listed && self.a_name(w) {
                listed = false;
            } else if !["a", "an", "the", "to"].contains(&w) && !HARNESSES.iter().any(|h| h.0 == w)
            {
                return false;
            }
        }
        false
    }

    /// Whether the sentence asks for what it names at `from..to`. `item`: it is a list item
    /// under a line that asks.
    fn asks(&self, tokens: &[Token], (from, to): (usize, usize), item: bool) -> bool {
        if self.asked_by_verb(tokens, (from, to)) {
            return true;
        }
        // "Opus for the review", "Sonnet subagents".
        let next = word(tokens.get(to));
        let for_it = next == Some("for") || next.is_some_and(|w| WORKERS.contains(&w));
        if !for_it || says_how(&tokens[to..]) {
            return false;
        }
        let only = |t: &Token| {
            word(Some(t)).is_some_and(|w| {
                ["a", "an", "the", "and"].contains(&w) || HARNESSES.iter().any(|h| h.0 == w)
            })
        };
        let start = tokens[..from]
            .iter()
            .rposition(|t| !only(t))
            .map_or(0, |i| i + 1);
        if start == 0 {
            return item;
        }
        // A further part of a sentence that already asks: "use X for this, and Y for that".
        let part = tokens[start - 1] == Token::Comma
            || word(tokens.get(start)).is_some_and(|w| w == "and");
        part && (0..start).any(|i| {
            word(tokens.get(i)).is_some_and(|w| self.a_name(w)) && {
                let mut end = i + 1;
                while word(tokens.get(end)).is_some_and(|w| self.a_name(w)) {
                    end += 1;
                }
                self.asked_by_verb(tokens, (i, end))
            }
        })
    }

    /// Whether these words, which hold no negation and are no question, ask for `wanted`.
    fn grants(&self, wanted: Wanted<'_>, tokens: &[Token], item: bool) -> bool {
        let harness = wanted.harness;
        let all: Vec<String> = tokens
            .iter()
            .filter_map(|t| word(Some(t)).map(str::to_owned))
            .collect();
        let named = |w: &str| HARNESSES.iter().any(|h| h.0 == w && h.1 == harness);
        let Some(model) = wanted.model else {
            if self.names_model(harness, &all) {
                return false;
            }
            return (0..tokens.len()).any(|i| {
                word(tokens.get(i)).is_some_and(named) && {
                    let code = word(tokens.get(i + 1)) == Some("code");
                    self.asks(tokens, (i, i + 1 + usize::from(code)), item)
                }
            });
        };
        let of = self.family_of(&self.group(harness, model));
        // A family's models in another harness than its own must be asked for there.
        let there =
            of.is_none_or(|(f, _)| home(f) == Some(harness)) || all.iter().any(|w| named(w));
        // "Opus on OpenCode" is not Claude's Opus.
        let elsewhere = |to: usize| {
            let on = ["on", "in", "via", "through", "with"];
            word(tokens.get(to)).is_some_and(|w| on.contains(&w))
                && word(tokens.get(to + 1))
                    .is_some_and(|w| HARNESSES.iter().any(|h| h.0 == w && h.1 != harness))
        };
        there
            && self
                .mentions(harness, model, tokens)
                .into_iter()
                .any(|at| !elsewhere(at.1) && self.asks(tokens, at, item))
    }

    /// Whether these words, which hold a negation, are about the model `wanted`, or about any
    /// model of the harness if it is its default. Read loosely: taking a wish back too often
    /// only asks.
    fn concerns(&self, wanted: Wanted<'_>, words: &[String]) -> bool {
        let harness = wanted.harness;
        let has = |w: &str| words.iter().any(|x| x == w);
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

    /// Whether this sentence, one of the two after one that asked, takes that back without
    /// naming it. `next`: it is the very next one.
    fn contradicts(&self, tokens: &[Token], next: bool) -> bool {
        let w = |i: usize| word(tokens.get(i));
        let no =
            matches!(w(0), Some("no" | "nope")) && !matches!(tokens.get(1), Some(Token::Word(_)));
        let words: Vec<&str> = tokens.iter().filter_map(|t| word(Some(t))).collect();
        let owned: Vec<String> = words.iter().map(|w| (*w).to_owned()).collect();
        let start = words.join(" ");
        let never = [
            "never mind",
            "nevermind",
            "scratch that",
            "on second thought",
        ];
        let other = matches!(w(0), Some("actually" | "instead" | "rather" | "wait"))
            && words.iter().any(|w| self.a_name(w));
        // "don't.", "not that one", "wait, don't": a no with nothing else that it could be about.
        // "Don't commit yet." and "No tests needed." are about something.
        let filler = [
            "no", "nope", "don't", "dont", "not", "that", "one", "wait", "actually", "oh", "but",
            "rather", "thanks", "sorry", "instead",
        ];
        let bare =
            negated(&owned).is_some() && words.iter().all(|w| filler.contains(w) || self.a_name(w));
        no && (bare || !self.named(&owned).is_empty())
            || next && (bare || other || never.iter().any(|n| start.starts_with(n)))
    }
}

fn blank(chars: &mut [char]) {
    for c in chars.iter_mut().filter(|c| **c != '\n') {
        *c = BLANK;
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

/// The length of the mark of a list item that `line` begins with.
fn bullet(line: &[char]) -> Option<usize> {
    let indent = line.iter().take_while(|c| matches!(c, ' ' | '\t')).count();
    let line = &line[indent..];
    let digits = line.iter().take_while(|c| c.is_ascii_digit()).count();
    let mark = match line.first()? {
        '-' | '*' | '+' | '\u{2022}' => 1,
        _ if digits > 0 && matches!(line.get(digits), Some('.' | ')')) => digits + 1,
        _ => return None,
    };
    let space = line.get(mark).is_some_and(|c| c.is_whitespace());
    space.then_some(indent + mark)
}

/// Where each sentence is: they end at a full stop before a space, at an empty line and before a
/// list item. A line break alone ends none, so that a wrapped "don't" keeps what it is about.
fn sentences(chars: &[char]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut from = 0;
    for (i, c) in chars.iter().enumerate() {
        let space_next = chars.get(i + 1).is_none_or(|c| c.is_whitespace());
        let stop = matches!(c, '.' | '!' | '?') && space_next && {
            let word: String = (chars[from..i].iter().rev())
                .take_while(|c| c.is_alphabetic())
                .collect();
            // The number of a list item, at the start of its line.
            let line = chars[..i]
                .iter()
                .rposition(|c| *c == '\n')
                .map_or(0, |n| n + 1);
            let mut before = chars[line..i].iter().skip_while(|c| c.is_whitespace());
            let number =
                before.next().is_some_and(char::is_ascii_digit) && before.all(char::is_ascii_digit);
            // "e.g.", "i.e.", "etc.", "vs."
            *c != '.' || !(number || word.chars().count() == 1 || word == "cte" || word == "sv")
        };
        let empty_line = *c == '\n'
            && (chars[i + 1..]
                .iter()
                .find(|c| !matches!(c, ' ' | '\t' | '\r')))
                == Some(&'\n');
        let item = *c == '\n' && bullet(&chars[i + 1..]).is_some();
        if stop || empty_line || item {
            out.push((from, i + 1));
            from = i + 1;
        }
    }
    out.push((from, chars.len()));
    out
}

/// The words of `text` without what Markdown and Bunshn show to be another's, as long as it
/// is: all else is blanked.
fn own_words(text: &str) -> Vec<char> {
    let mut chars: Vec<char> = text.chars().collect();
    let code = crate::skills::code(&chars);
    for (c, code) in chars.iter_mut().zip(code) {
        if code && *c != '\n' {
            *c = BLANK;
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

/// Whether a sentence of these words also stands in `other`, a sentence of another's: as it is,
/// or by a run of words, or by most of them.
fn stands_in(words: &[String], other: &[String], reply: bool) -> bool {
    let run = |n: usize| {
        words
            .windows(n)
            .any(|run| other.windows(n).any(|o| o == run))
    };
    let mut left: Vec<&String> = other.iter().collect();
    let shared = words
        .iter()
        .filter(|w| {
            let at = left.iter().position(|l| l == w);
            at.map(|i| left.swap_remove(i)).is_some()
        })
        .count();
    words.len() <= other.len() && run(words.len())
        || words.len() >= RUN && run(RUN)
        // A long sentence of an agent's has most words of many a short one.
        || words.len() > 2
            && shared * 2 > words.len()
            && (!reply || other.len() <= words.len() * 2)
}

/// The words of each sentence of a text.
pub fn sentence_words(text: &str) -> Vec<Vec<String>> {
    let chars: Vec<char> = text.chars().collect();
    let all = sentences(&chars).into_iter();
    all.map(|(from, to)| words(&chars[from..to]))
        .filter(|w| !w.is_empty())
        .collect()
}

/// The user's own words of a message, `text` without its attached files: what [`Said::own`]
/// keeps. `sources` are what somebody else wrote and the user could have sent on. Also how many
/// of their sentences it was compared with, never more than [`MAX_COMPARED`].
pub fn own(
    text: &str,
    sources: impl IntoIterator<Item = Source>,
    names: &Names,
) -> (String, usize) {
    let all: Vec<char> = text.chars().collect();
    let mut own = own_words(text);
    let typed: Vec<_> = sentences(&all)
        .into_iter()
        .map(|(from, to)| {
            let words = words(&all[from..to]);
            let keys: Vec<String> = names.named(&words).into_iter().map(|n| n.0).collect();
            (from, to, words, keys)
        })
        // What names nothing grants nothing: no need to look where it is from.
        .filter(|s| !s.3.is_empty())
        .collect();
    let whole_typed = words(&all);
    let needles = names.needles(text);
    let mut compared = 0;
    let mut theirs = Vec::new();
    for source in sources {
        let whole = source.text.trim();
        if whole.is_empty() {
            continue;
        }
        let short = whole.chars().count() < SHORT_PASTE;
        if source.kind == Kind::Pasted || !short {
            for piece in [whole.to_owned(), whole.replace("\r\n", "\n")] {
                let length = piece.chars().count();
                for (at, _) in text.match_indices(&piece) {
                    // A short one goes only as words of its own: "s" is not in every word.
                    let inside = |a: Option<char>, b: Option<char>| {
                        a.is_some_and(char::is_alphanumeric) && b.is_some_and(char::is_alphanumeric)
                    };
                    let after = &text[at + piece.len()..];
                    if short
                        && (inside(text[..at].chars().next_back(), piece.chars().next())
                            || inside(piece.chars().next_back(), after.chars().next()))
                    {
                        continue;
                    }
                    let from = text[..at].chars().count();
                    blank(&mut own[from..from + length]);
                }
            }
        }
        let chars: Vec<char> = whole.chars().collect();
        let same = source.kind == Kind::Reply && words(&chars) == whole_typed;
        if same {
            blank(&mut own);
        }
        // Only the sentences that could have supplied something: they name what is named here.
        let lower = whole.to_lowercase();
        if theirs.len() > MAX_COMPARED || !needles.iter().any(|n| lower.contains(n.as_str())) {
            continue;
        }
        for sentence in sentence_words(whole) {
            let keys: Vec<String> = names.named(&sentence).into_iter().map(|n| n.0).collect();
            if keys.iter().any(|k| typed.iter().any(|t| t.3.contains(k))) {
                theirs.push((sentence, keys, source.kind));
            }
        }
    }
    // More than can be compared: nothing that is named is then known to be the user's own.
    if theirs.len() > MAX_COMPARED {
        for (from, to, ..) in &typed {
            blank(&mut own[*from..*to]);
        }
    }
    for (from, to, words, keys) in &typed {
        for (sentence, their_keys, kind) in &theirs {
            if compared == MAX_COMPARED {
                blank(&mut own[*from..*to]);
                break;
            }
            if !keys.iter().any(|k| their_keys.contains(k)) {
                continue;
            }
            compared += 1;
            let reply = *kind == Kind::Reply;
            if (!reply || words.len() >= RUN) && stands_in(words, sentence, reply) {
                blank(&mut own[*from..*to]);
                break;
            }
        }
    }
    (own.into_iter().collect(), compared)
}

/// Whether the user said, by `said` (oldest first), that they want `wanted`: the latest sentence
/// that is about it decides. `Some(false)`: they took it back. `None`: they never said, or only
/// took back what they said of a harness.
pub fn verdict(said: &[Said], wanted: Wanted<'_>, names: &Names) -> Option<bool> {
    let mut verdict = None;
    // How many sentences after one that asked can still take it back, also in the next message.
    let mut open = 0u8;
    let harness: Vec<&str> = HARNESSES
        .iter()
        .filter(|h| h.1 == wanted.harness)
        .map(|h| h.0)
        .collect();
    for said in said {
        let typed = bunshn_protocol::split_attachments(&said.text).1;
        let all: Vec<char> = typed.chars().collect();
        let own: Vec<char> = said.own.chars().collect();
        // A list under a "don't" keeps it, and one under "Use these:" asks.
        let (mut no_list, mut asked_list) = (false, false);
        // A number in the middle of a line is a sentence by itself.
        let mut after_number = false;
        for (from, to) in sentences(&all) {
            let mut sentence = &all[from..to];
            let item = bullet(sentence);
            let numbered = after_number
                || sentence[..item.unwrap_or(0)]
                    .iter()
                    .any(char::is_ascii_digit);
            sentence = &sentence[item.unwrap_or(0)..];
            let whole = words(sentence);
            if whole.is_empty() {
                continue;
            }
            after_number = whole.len() == 1 && whole[0].chars().all(|c| c.is_ascii_digit());
            if after_number {
                continue;
            }
            let start = from + item.unwrap_or(0);
            let mine = own.get(start..to).unwrap_or_default();
            let no = negated(&whole);
            let question = sentence.iter().enumerate().any(|(i, c)| {
                *c == '?' && sentence.get(i + 1).is_none_or(|c| !c.is_alphanumeric())
            });
            if item.is_none() {
                no_list = no.is_some();
                asked_list =
                    !said.gone && no.is_none() && !question && asks_for_a_list(sentence, mine);
            }
            let taken = open > 0 && names.contradicts(&tokens(sentence), open == 2);
            open = open.saturating_sub(1);
            if taken {
                verdict = Some(false);
                open = 0;
            }
            // "Make that Sonnet", "Sonnet instead".
            let replaces = (whole.starts_with(&["make".into(), "that".into()])
                || whole.starts_with(&["make".into(), "it".into()])
                || whole.iter().any(|w| w == "instead"))
                && !names.named(&whole).is_empty();
            if replaces && verdict == Some(true) && !names.concerns(wanted, &whole) {
                verdict = Some(false);
            }
            if let Some(no) = no.or((item.is_some() && no_list).then_some(0)) {
                let is = |w: &String| harness.contains(&w.as_str());
                // "Stop using Claude" is about all that it has.
                let unused = whole[no..]
                    .windows(2)
                    .any(|w| matches!(w[0].as_str(), "use" | "using") && is(&w[1]));
                if unused || names.concerns(wanted, &whole) {
                    verdict = Some(false);
                } else if wanted.model.is_none()
                    && verdict == Some(true)
                    && whole[no..].iter().any(is)
                {
                    verdict = None;
                }
                continue;
            }
            // "1. Choose Codex 2. Click Save": a step of what somebody is to click.
            let step = numbered
                && !whole.iter().any(|w| w == "for")
                && (whole.iter().any(|w| w == "choose" || w == "pick")
                    || whole.windows(2).any(|w| w[0] == "switch" && w[1] == "to"));
            let about_others = OTHERS.contains(&whole[0].as_str());
            if said.gone || question || taken || step || about_others {
                continue;
            }
            if names.grants(wanted, &tokens(mine), item.is_some() && asked_list) {
                verdict = Some(true);
                open = 2;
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
                model(Claude, &["haiku", "claude-haiku-5-5"], "Haiku"),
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

    fn typed(text: &str, gone: bool) -> Said {
        Said {
            text: text.to_owned(),
            own: own(&bunshn_protocol::split_attachments(text).1, [], &names()).0,
            gone,
        }
    }

    fn says(texts: &[&str], harness: Provider, model: Option<&str>) -> bool {
        says_in(&names(), texts, harness, model)
    }

    fn says_in(names: &Names, texts: &[&str], harness: Provider, model: Option<&str>) -> bool {
        let said: Vec<Said> = texts.iter().map(|t| typed(t, false)).collect();
        verdict(&said, Wanted { harness, model }, names) == Some(true)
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
            ("use Opus, please", Claude, Some("opus")),
            ("try Opus 5.6 on it", Claude, Some("opus")),
            ("try claude-opus-5-5 on it", Claude, Some("claude-opus-5-5")),
            (
                "I want you to use Opus 5.5",
                Claude,
                Some("claude-opus-5-5"),
            ),
            ("let Astra check it", Codex, Some("gpt-6.3-astra")),
            ("let Sol check it", Codex, Some("gpt-6-sol")),
            ("let GPT-5.6 Sol check it", Codex, Some("gpt-5.6-sol")),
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
        assert!(!opus(&["use Opus", "stop using Opus"]));
        assert!(!opus(&["use Opus", "no more `Opus`"]));
        assert!(opus(&["no Opus", "ok, use Opus now"]));
        assert!(opus(&["use Opus", "carry on, no rush"]));
        assert!(!says(&["use Codex", "not Astra"], Codex, None));
    }

    #[test]
    fn what_is_gone_only_takes_back() {
        let said = |a: &str, gone: bool, b: &str, gone_b: bool| {
            let said = [typed(a, gone), typed(b, gone_b)];
            let wanted = Wanted {
                harness: Claude,
                model: Some("opus"),
            };
            verdict(&said, wanted, &names()) == Some(true)
        };
        assert!(!said("use Opus", true, "go on", false));
        assert!(!said("use Opus", false, "no Opus", true));
    }

    fn grants_opus(text: &str, sources: Vec<Source>) -> bool {
        let said = [Said {
            text: text.into(),
            own: own(text, sources, &names()).0,
            gone: false,
        }];
        let wanted = Wanted {
            harness: Claude,
            model: Some("opus"),
        };
        verdict(&said, wanted, &names()) == Some(true)
    }

    fn from(text: &str, kind: Kind) -> Source {
        Source {
            text: text.into(),
            kind,
        }
    }

    #[test]
    fn what_another_wrote_is_not_the_users_own() {
        let said = |text: &str, theirs: &str, kind| grants_opus(text, vec![from(theirs, kind)]);
        let long = "These checks fail on pull request #1: use Opus to find the cause.";
        assert!(!said(long, long, Kind::Offered));
        assert!(!said(&format!("{long} Thanks."), long, Kind::Offered));
        // Sent as it is, and with a word added.
        assert!(!said("use Opus", "use Opus", Kind::Offered));
        assert!(!said(
            "please use Opus now",
            "You should use Opus now.",
            Kind::Prompt
        ));
        let all = "then use Opus for all of it";
        assert!(!said(
            "go on and then use Opus for all of the tests",
            all,
            Kind::Reply
        ));
        assert!(said("please use Opus", "use Sonnet", Kind::Offered));
        assert!(said("Fine. use Opus", "Fine.", Kind::Offered));
        // Pasted, however short.
        assert!(!said("use Opus", "Opus", Kind::Pasted));
        assert!(!said("now, use Opus", "use Opus", Kind::Pasted));
    }

    /// What an agent said is not the source of a few words that the user types themselves.
    #[test]
    fn a_long_history_leaves_the_users_wish() {
        let long = "I will use the tests for the review. The build is ready for use. \
                    Shall I use Opus? You could use Opus for that, or not use the model at all."
            .repeat(50);
        let reply = |t: &str| vec![from(&long, Kind::Reply), from(t, Kind::Reply)];
        assert!(grants_opus("use Opus for the review", reply("Done.")));
        assert!(grants_opus("use Opus", reply("Shall I use Opus?")));
        // Five words of it, or the whole message, are its own.
        assert!(!grants_opus(
            "use Opus for that part",
            reply("You could use Opus for that part.")
        ));
        assert!(!grants_opus("use Opus", reply("Use Opus")));
        // A sentence that does not name it cannot have supplied it.
        let other = vec![from("use the model for the review", Kind::Prompt)];
        assert!(grants_opus("use Opus for the review", other));
    }

    #[test]
    fn judging_stays_small() {
        // More than is compared, and no more: this is slow without optimisation.
        let many = |t: &str| {
            vec![from(
                &format!("{t} ").repeat(MAX_COMPARED + 1_000),
                Kind::Reply,
            )]
        };
        let compared = |text: &str, theirs: &str| own(text, many(theirs), &names()).1;
        assert_eq!(
            compared("fix the build and the tests now", "Opus did it."),
            0
        );
        assert_eq!(compared("use Opus for the review", "The build is done."), 0);
        let text = "use Opus for the review. ".repeat(100);
        assert_eq!(compared(&text, "Opus did it."), MAX_COMPARED);
        // What names another counts for nothing, however much of it there is.
        let mut other = many("Sonnet did it.");
        other.push(from("use Opus for the review.", Kind::Prompt));
        assert!(!grants_opus("use Opus for the review.", other));
        assert!(grants_opus("use Opus", many("Sonnet did it.")));
        // What could not be compared in full is not taken for the user's own.
        assert!(!grants_opus(&text, many("Opus did it.")));
    }

    /// Without a list, nothing.
    #[test]
    fn with_nothing_listed() {
        let says =
            |text: &str, model: &str| says_in(&Names::default(), &[text], Claude, Some(model));
        assert!(!says("use opus", "opus"));
        assert!(!says("use claude-opus-5-5", "claude-opus-5-5"));
    }

    #[test]
    fn only_a_sentence_that_asks() {
        for (text, harness, model) in [
            ("Why did Opus fail here?", Claude, Some("opus")),
            ("Opus is too expensive", Claude, Some("opus")),
            ("Use Opus? No, Sonnet.", Claude, Some("opus")),
            ("Use Opus? No, Sonnet.", Claude, Some("sonnet")),
            ("Nimm kein Opus", Claude, Some("opus")),
            ("Write a short fable", Claude, Some("fable")),
            ("Claude, fix this", Claude, None),
            ("what is wrong with Opus", Claude, Some("opus")),
            ("find the best way", Claude, Some("best")),
            ("don't use Opus", Claude, Some("opus")),
            ("Use Opus. No, Sonnet.", Claude, Some("opus")),
            ("Use Opus. It is slow. No, wait.", Claude, Some("opus")),
            ("Use Opus. Actually, Sonnet.", Claude, Some("opus")),
            ("If you have to choose, Opus is dear", Claude, Some("opus")),
            ("Don't do this:\n- use Opus", Claude, Some("opus")),
            ("never\n\n1) use Opus", Claude, Some("opus")),
            ("use `x` Opus", Claude, Some("opus")),
        ] {
            assert!(!says(&[text], harness, model), "{text:?} {model:?}");
        }
        for (text, harness, model) in [
            ("use Sonnet for the building", Claude, Some("sonnet")),
            (
                "Do the building itself through Sonnet subagents",
                Claude,
                Some("sonnet"),
            ),
            (
                "use Sonnet for building, and Haiku for lookups",
                Claude,
                Some("haiku"),
            ),
            ("give it to Codex", Codex, None),
            ("switch to Opus 5.6", Claude, Some("opus")),
            ("go with Opus", Claude, Some("opus")),
            ("launch Opus", Claude, Some("opus")),
            (
                "Use these:\n- Sonnet for the building\n- tests",
                Claude,
                Some("sonnet"),
            ),
            ("use Sonnet and Opus", Claude, Some("opus")),
        ] {
            assert!(says(&[text], harness, model), "{text:?} {model:?}");
        }
    }

    #[test]
    fn only_a_listed_id_that_tells() {
        let mut names = names();
        for (harness, id) in [(Codex, "best"), (Claude, "default"), (Claude, "plain")] {
            names.models.push(Model {
                harness,
                ids: vec![id.into()],
                name: id.into(),
            });
        }
        for (text, harness, model) in [
            ("use best", Codex, "best"),
            ("use default", Claude, "default"),
            ("use plain", Claude, "plain"),
            ("use claude-opus-9", Claude, "claude-opus-9"),
        ] {
            assert!(!says_in(&names, &[text], harness, Some(model)), "{text}");
        }
        assert!(says_in(
            &names,
            &["use zen/glm-5"],
            OpenCode,
            Some("zen/glm-5")
        ));
    }

    #[test]
    fn a_family_name_that_two_models_fit_asks() {
        let mut names = names();
        for (harness, id, name) in [
            (OpenCode, "github/claude-opus-5-6", "Claude Opus 5.6"),
            (Claude, "claude-opus-5-6-fast", "Opus 5.6 Fast"),
            (Claude, "claude-haiku-4-5", "Haiku 4.5"),
            (Claude, "claude-haiku-5-5", "Haiku 5.5"),
        ] {
            names.models.push(Model {
                harness,
                ids: vec![id.into()],
                name: name.into(),
            });
        }
        let says = |text: &str, harness, model| says_in(&names, &[text], harness, Some(model));
        assert!(!says(
            "use Opus on OpenCode",
            OpenCode,
            "anthropic/claude-opus-5-6"
        ));
        assert!(!says("use Opus 5.6", Claude, "opus"));
        assert!(!says("use Opus 5.6", Claude, "claude-opus-5-6-fast"));
        // Without a version the alias, else the newest.
        assert!(says("use Opus", Claude, "opus"));
        assert!(says("use Haiku", Claude, "claude-haiku-5-5"));
        assert!(!says("use Haiku", Claude, "claude-haiku-4-5"));
        assert!(!says_in(
            &Names::default(),
            &["use opus"],
            Claude,
            Some("opus")
        ));
    }

    #[test]
    fn a_no_to_a_harness_takes_only_its_default_back() {
        let opus = |texts: &[&str]| says(texts, Claude, Some("opus"));
        assert!(opus(&["use Opus", "Claude, don't touch the tests"]));
        assert!(opus(&["use Opus", "no need to update the Claude docs"]));
        let claude = |texts: &[&str]| says(texts, Claude, None);
        assert!(claude(&[
            "give it to Claude",
            "Claude, don't touch the tests"
        ]));
        assert!(!claude(&["give it to Claude", "don't use Claude"]));
        let wanted = Wanted {
            harness: Claude,
            model: None,
        };
        let no = [typed("not Claude for this", false)];
        assert_eq!(verdict(&no, wanted, &names()), None);
        // A new list item ends a sentence.
        assert!(says(
            &["Rules:\n- no new files\n- use Opus for review"],
            Claude,
            Some("opus")
        ));
    }

    #[test]
    fn an_ordinary_sentence_asks_for_nothing() {
        for (text, harness, model) in [
            ("Fix the crash in Codex", Codex, None),
            ("Take Codex out of the settings page", Codex, None),
            ("Codex for Windows is broken", Codex, None),
            ("Claude threads hang after a restart", Claude, None),
            ("Using Opus costs too much", Claude, Some("opus")),
            ("When I use Codex the picker flickers", Codex, None),
            ("When I use Opus it fails", Claude, Some("opus")),
            ("I have Codex installed", Codex, None),
            ("The review by Opus was wrong", Claude, Some("opus")),
            ("Write a note on Opus", Claude, Some("opus")),
            ("Skip the part to use Opus", Claude, Some("opus")),
            ("I want a fable about a fox", Claude, Some("fable")),
            ("Codex for its part failed", Codex, None),
            ("write a story in the fable style", Claude, Some("fable")),
            ("- Codex for Windows is broken", Codex, None),
            ("Use these:\n- Codex for Windows is broken", Codex, None),
            ("Plan:\n- Sonnet for the building", Claude, Some("sonnet")),
            ("use Opus, and Codex for Windows is broken", Codex, None),
            ("Sonnet subagents do the building.", Claude, Some("sonnet")),
        ] {
            assert!(!says(&[text], harness, model), "{text:?} {model:?}");
        }
        for (text, harness, model) in [
            ("Please use Opus for the review", Claude, Some("opus")),
            ("OK, use Codex for this", Codex, None),
            ("Use these:\n- Haiku for lookups", Claude, Some("haiku")),
            ("I want you to use Opus", Claude, Some("opus")),
            ("let's use Codex", Codex, None),
            ("you can use Sonnet", Claude, Some("sonnet")),
            ("Read it first; then use Opus", Claude, Some("opus")),
            ("hand this to Codex", Codex, None),
            (
                "Do the building itself through Sonnet subagents",
                Claude,
                Some("sonnet"),
            ),
        ] {
            assert!(says(&[text], harness, model), "{text:?} {model:?}");
        }
    }

    #[test]
    fn a_later_message_takes_back() {
        let opus = |texts: &[&str]| says(texts, Claude, Some("opus"));
        for later in [
            "No, Sonnet.",
            "wait, don't",
            "Make that Sonnet",
            "Sonnet instead",
            "Stop using Claude",
            "don't use Claude",
        ] {
            assert!(!opus(&["use Opus", later]), "{later}");
        }
        assert!(!opus(&["use Opus", "carry on", "Make it Sonnet."]));
        assert!(opus(&["use Opus", "carry on, no rush"]));
        assert!(says(
            &["use Opus", "use Sonnet instead"],
            Claude,
            Some("sonnet")
        ));
    }

    #[test]
    fn a_name_in_passing_asks_for_nothing() {
        for (text, harness, model) in [
            ("We build and use Codex adapters", Codex, None),
            ("The docs say: use Codex for reviews", Codex, None),
            ("use the Codex parser as an example", Codex, None),
            ("Let Codex threads show a badge", Codex, None),
            (
                "Use Opus and Sonnet icons in the list",
                Claude,
                Some("opus"),
            ),
            (
                "Use Opus and Sonnet icons in the list",
                Claude,
                Some("sonnet"),
            ),
            ("They open the app and use Codex", Codex, None),
            ("pick Codex in the menu, then save", Codex, None),
            ("1. Choose Codex 2. Click Save", Codex, None),
            ("1. Choose Codex\n2. Click Save", Codex, None),
            ("Steps:\n1) switch to Codex\n2) save", Codex, None),
            ("Don't do these:\n1. use Opus", Claude, Some("opus")),
        ] {
            assert!(!says(&[text], harness, model), "{text:?} {model:?}");
        }
        for (text, harness, model) in [
            ("let Claude Code do it", Claude, None),
            ("use Codex.", Codex, None),
            ("use Codex and test it", Codex, None),
            ("use Opus, Sonnet and Haiku for this", Claude, Some("opus")),
            ("1. use Codex for the review", Codex, None),
            ("use Sonnet 5.5 please", Claude, Some("sonnet")),
            ("use Codex [see below]", Codex, None),
        ] {
            assert!(says(&[text], harness, model), "{text:?} {model:?}");
        }
    }

    #[test]
    fn only_a_bare_no_takes_back_without_a_name() {
        let opus = |later: &str| says(&["use Opus", later], Claude, Some("opus"));
        for later in [
            "Don't commit yet.",
            "No tests needed.",
            "No, the bug is elsewhere.",
        ] {
            assert!(opus(later), "{later}");
        }
        for later in [
            "no",
            "don't",
            "Not that one.",
            "wait, don't",
            "No, Sonnet.",
            "No, wait.",
            "No, use Sonnet.",
        ] {
            assert!(!opus(later), "{later}");
        }
    }
}
