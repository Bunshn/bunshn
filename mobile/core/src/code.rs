//! Colours for the code in replies. A small reader of its own rather than the desktop's syntect,
//! whose grammars would add megabytes to the app: it knows words, strings, comments and numbers,
//! not grammar. A language it does not know stays plain.

use Token::*;

/// A stretch of code in one colour, 0xRRGGBB. `start` and `end` count UTF-16 units, as Kotlin
/// does.
#[derive(uniffi::Record, Debug, Clone, Copy, PartialEq)]
pub struct Paint {
    pub start: u32,
    pub end: u32,
    pub colour: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Token {
    Keyword,
    Text,
    Comment,
    Function,
    Type,
    Number,
    Property,
}

/// By [`Token`], from `SYNTAX_THEMES` in the desktop's `theme.rs`: "Match palette" there.
#[rustfmt::skip]
const COLOURS: [[u32; 7]; 4] = [
    [0xFF8A6B, 0x8FD3A8, 0x7889A1, 0x8CC0F5, 0xE6C27A, 0xD9A8F0, 0x9AD4E6],
    [0xB9331A, 0x1F7A4D, 0x5E6B82, 0x1A54A3, 0x8A5E00, 0x7A3FB0, 0x0F6E86],
    [0xCBA6F7, 0xA6E3A1, 0x9399B2, 0x89B4FA, 0xF9E2AF, 0xFAB387, 0xB4BEFE],
    [0x8839EF, 0x40A02B, 0x7C7F93, 0x1E66F5, 0xDF8E1D, 0xFE640B, 0x7287FD],
];

/// Longer code stays plain, so that a huge block does not hold up the screen.
const MOST: usize = 60_000;

/// The colours of `code`, in the brand palette `palette` (as for `brand_palette`). `lang` is what
/// stands behind the fence.
#[uniffi::export]
pub fn paint_code(code: String, lang: String, palette: String, dark: bool) -> Vec<Paint> {
    let at = usize::from(palette == "catppuccin") * 2 + usize::from(!dark);
    let paint = |(start, end, token): (u32, u32, Token)| Paint {
        start,
        end,
        colour: COLOURS[at][token as usize],
    };
    tokens(&code, &lang).into_iter().map(paint).collect()
}

#[derive(Clone, Copy, PartialEq)]
enum Family {
    /// Braces, `//` and `/* */`.
    C,
    /// `#` comments and three quotes.
    Python,
    Shell,
    /// `key = value`, `key: value`; with `#` comments, but for JSON.
    Data,
    Sql,
    Markup,
    Diff,
}

struct Lang {
    family: Family,
    words: &'static str,
}

fn lang(name: &str) -> Option<Lang> {
    // "rust,ignore", "ts title=x"
    let name = name.split([',', ' ', '{']).next()?.to_ascii_lowercase();
    let (family, words) = match &*name {
        "rust" | "rs" => (
            Family::C,
            "as async await break const continue crate dyn else enum extern false fn for if impl in \
             let loop match mod move mut pub ref return self Self static struct super trait true \
             type unsafe use where while",
        ),
        "kotlin" | "kt" | "kts" | "java" | "swift" | "scala" | "dart" | "groovy" | "gradle" => (
            Family::C,
            "abstract as break by case catch class companion const constructor continue data \
             default do else enum extends extension false final finally for fun func guard if \
             implements import in init instanceof interface internal is let new nil null object \
             open operator override package private protected protocol public return sealed self \
             static struct super suspend switch this throw throws true try typealias val var void \
             when where while int long boolean char double float",
        ),
        "javascript" | "js" | "jsx" | "mjs" | "typescript" | "ts" | "tsx" => (
            Family::C,
            "as async await break case catch class const continue debugger default delete do else \
             enum export extends false finally for from function get if implements import in \
             instanceof interface let new null of private public readonly return set static super \
             switch this throw true try type typeof undefined var void while yield string number \
             boolean any",
        ),
        "c" | "h" | "cpp" | "c++" | "cc" | "hpp" | "cs" | "csharp" | "c#" | "glsl" | "wgsl"
        | "php" | "zig" => (
            Family::C,
            "async auto await bool break case catch char class const constexpr continue default \
             delete do double else enum explicit extern false float fn for foreach friend function \
             get goto if in inline int internal interface is long namespace new null nullptr \
             operator out override private protected public readonly ref return set short signed \
             sizeof static string struct switch template this throw true try typedef typename union \
             unsigned using var virtual void volatile while",
        ),
        "go" | "golang" => (
            Family::C,
            "break case chan const continue default defer else fallthrough false for func go goto \
             if import interface map nil package range return select struct switch true type var \
             string int bool error byte",
        ),
        "css" | "scss" | "less" => (Family::C, "important"),
        "json" | "jsonc" | "json5" => (Family::Data, "true false null"),
        "toml" | "yaml" | "yml" | "ini" | "conf" | "properties" | "env" => {
            (Family::Data, "true false null yes no on off")
        }
        "python" | "py" | "gdscript" | "gd" => (
            Family::Python,
            "and as assert async await break class class_name continue def del elif else except \
             extends False finally for from func global if import in is lambda None nonlocal not or \
             pass raise return self signal True try var while with yield true false null",
        ),
        "ruby" | "rb" | "elixir" | "ex" => (
            Family::Python,
            "alias and begin break case class def do else elsif end ensure false for if in module \
             next nil not or raise require rescue return self super then true unless until when \
             while yield",
        ),
        "bash" | "sh" | "shell" | "zsh" | "fish" | "console" | "powershell" | "pwsh" | "ps1"
        | "dockerfile" | "docker" | "makefile" | "make" => (
            Family::Shell,
            "case do done elif else esac export fi for foreach function if in local param return \
             then until while FROM RUN COPY ENV CMD ENTRYPOINT WORKDIR ARG EXPOSE",
        ),
        "sql" | "sqlite" | "postgres" | "postgresql" | "mysql" => (
            Family::Sql,
            "add all alter and as asc begin between by case check commit constraint create default \
             delete desc distinct drop else end exists foreign from group having in index inner \
             insert into is join key left like limit not null offset on or order outer primary \
             references right rollback select set table then transaction union unique update using \
             values view when where with integer text real blob boolean varchar",
        ),
        "html" | "xml" | "svg" | "vue" | "svelte" => (Family::Markup, ""),
        "diff" | "patch" => (Family::Diff, ""),
        _ => return None,
    };
    Some(Lang { family, words })
}

/// What is coloured in `code`, in order.
fn tokens(code: &str, name: &str) -> Vec<(u32, u32, Token)> {
    let Some(lang) = lang(name).filter(|_| code.len() <= MOST) else {
        return Vec::new();
    };
    let c: Vec<char> = code.chars().collect();
    let mut found = Vec::new();
    let mut i = 0;
    while i < c.len() {
        let (end, token) = next(&c, i, &lang);
        if let Some(token) = token {
            found.push((i, end, token));
        }
        i = end;
    }
    // Chars to UTF-16 units, in one walk.
    let (mut at, mut units) = (0, 0);
    let mut unit = |to: usize| {
        units += c[at..to].iter().map(|c| c.len_utf16() as u32).sum::<u32>();
        at = to;
        units
    };
    let mut place = |(start, end, token)| (unit(start), unit(end), token);
    found.drain(..).map(&mut place).collect()
}

/// Where the piece that starts at `i` ends (always behind `i`), and what it is.
fn next(c: &[char], i: usize, lang: &Lang) -> (usize, Option<Token>) {
    let family = lang.family;
    let at = |s: &str| s.chars().enumerate().all(|(n, x)| c.get(i + n) == Some(&x));
    let line_end = || {
        let rest = c[i..].iter().position(|x| *x == '\n');
        rest.map_or(c.len(), |n| i + n)
    };
    // Behind the next `end`, looking from `from`.
    let past = |from: usize, end: &str| {
        let end: Vec<char> = end.chars().collect();
        let rest = c.get(from..).unwrap_or_default();
        let found = rest.windows(end.len()).position(|w| w == end);
        found.map_or(c.len(), |n| from + n + end.len())
    };
    let before = i.checked_sub(1).map(|n| c[n]);
    let starts_line = before.is_none_or(|b| b == '\n');
    if family == Family::Diff {
        let token = match c[i] {
            '+' if starts_line => Some(Text),
            '-' if starts_line => Some(Keyword),
            '@' if starts_line => Some(Function),
            _ => None,
        };
        return (line_end().max(i + 1), token);
    }
    let comment = match family {
        Family::C => at("//"),
        Family::Sql => at("--"),
        Family::Python => c[i] == '#',
        // `$#` and `a#b` are none.
        Family::Shell | Family::Data => c[i] == '#' && before.is_none_or(char::is_whitespace),
        Family::Markup | Family::Diff => false,
    };
    if comment {
        return (line_end(), Some(Comment));
    }
    if matches!(family, Family::C | Family::Sql) && at("/*") {
        return (past(i + 2, "*/"), Some(Comment));
    }
    if family == Family::Markup && at("<!--") {
        return (past(i + 4, "-->"), Some(Comment));
    }
    if family == Family::Python && (at("\"\"\"") || at("'''")) {
        let three: String = c[i..i + 3].iter().collect();
        return (past(i + 3, &three), Some(Text));
    }
    let quote = c[i];
    if matches!(quote, '"' | '\'' | '`') {
        // `'a` in Rust, `don't` in the text of a page: not a string.
        let lone = quote == '\''
            && (family == Family::Markup && before.is_some_and(char::is_alphanumeric)
                || lang.words.contains("impl ")
                    && c.get(i + 1) != Some(&'\\')
                    && c.get(i + 2) != Some(&'\''));
        if lone {
            return (i + 1, None);
        }
        let mut end = i + 1;
        while end < c.len() && c[end] != quote {
            // Most strings end on their line; one that is still being written does.
            if c[end] == '\n' && quote == '\'' && family != Family::Shell {
                return (end, Some(Text));
            }
            end += if c[end] == '\\' { 2 } else { 1 };
        }
        let end = (end + 1).min(c.len());
        let key = family == Family::Data && follows(c, end, ':');
        return (end, Some(if key { Property } else { Text }));
    }
    if quote.is_ascii_digit() {
        // `1.5`, but not all of `1..9` or `1.max(2)`.
        let digit = |n: usize| c.get(n).is_some_and(char::is_ascii_digit);
        let more = |n: usize| {
            c[n].is_alphanumeric() || c[n] == '_' || c[n] == '.' && digit(n - 1) && digit(n + 1)
        };
        let end = (i..c.len()).find(|n| !more(*n)).unwrap_or(c.len());
        return (end, Some(Number));
    }
    if family == Family::Shell && quote == '$' {
        let more = |x: &char| x.is_alphanumeric() || matches!(x, '_' | ':');
        let n = c[i + 1..].iter().take_while(|x| more(x)).count();
        // `$ ls` in a console is its prompt.
        return (i + 1 + n, (n > 0).then_some(Property));
    }
    if !(quote.is_alphabetic() || quote == '_') {
        return (i + 1, None);
    }
    let dashes = matches!(family, Family::Shell | Family::Data | Family::Markup);
    let more = |x: &char| x.is_alphanumeric() || *x == '_' || dashes && *x == '-';
    let end = i + c[i..].iter().take_while(|x| more(x)).count();
    (end, word(c, i, end, lang))
}

/// The first thing behind `end` on its line is `what`.
fn follows(c: &[char], end: usize, what: char) -> bool {
    let mut rest = c[end..].iter();
    rest.find(|x| !matches!(x, ' ' | '\t')) == Some(&what)
}

fn word(c: &[char], start: usize, end: usize, lang: &Lang) -> Option<Token> {
    let word: String = c[start..end].iter().collect();
    let mut back = c[..start].iter().rev();
    let before = back.clone().next();
    let family = lang.family;
    if family == Family::Markup {
        return match before {
            Some('<' | '/') => Some(Keyword),
            _ if c.get(end) == Some(&'=') => Some(Property),
            _ => None,
        };
    }
    if family == Family::Data && (follows(c, end, ':') || follows(c, end, '=')) {
        return Some(Property);
    }
    let member = before == Some(&'.');
    let known = |w: &str| lang.words.split_whitespace().any(|k| k == w);
    let lower = family == Family::Sql && known(&word.to_ascii_lowercase());
    if !member && (lower || known(&word)) {
        return Some(Keyword);
    }
    match family {
        Family::Data => return None,
        // The command: first on its line, or behind a pipe and the like.
        Family::Shell => {
            let first = back.find(|x| !matches!(x, ' ' | '\t'));
            let first = first.is_none_or(|x| matches!(x, '\n' | '|' | '&' | ';' | '(' | '$'));
            return first.then_some(Function);
        }
        _ => {}
    }
    let macro_call = c.get(end) == Some(&'!') && matches!(c.get(end + 1), Some('(' | '[' | '{'));
    let named: String = c[start.saturating_sub(12)..start].iter().collect();
    let named = named.split_whitespace().last().unwrap_or_default();
    let named = matches!(named, "fn" | "fun" | "func" | "function" | "def");
    if c.get(end) == Some(&'(') || macro_call || named {
        return Some(Function);
    }
    if word.starts_with(char::is_uppercase) {
        let constant = word.len() > 1 && !word.contains(char::is_lowercase);
        return Some(if constant { Number } else { Type });
    }
    member.then_some(Property)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The coloured words of `code`, each with its token.
    fn read(code: &str, lang: &str) -> Vec<(String, Token)> {
        let units: Vec<u16> = code.encode_utf16().collect();
        let word = |(a, b, t): (u32, u32, Token)| {
            let text = String::from_utf16(&units[a as usize..b as usize]).unwrap();
            (text, t)
        };
        tokens(code, lang).into_iter().map(word).collect()
    }

    fn is(got: Vec<(String, Token)>, want: &[(&str, Token)]) {
        let got: Vec<_> = got.iter().map(|(w, t)| (&**w, *t)).collect();
        assert_eq!(got, want);
    }

    #[test]
    fn code_is_coloured_by_its_language() {
        // The emoji takes two UTF-16 units: what follows it must not shift.
        is(
            read(
                "// \u{1f980} hi\nlet s: &'a Foo = run(\"x\", 'y', 2);",
                "rust",
            ),
            &[
                ("// \u{1f980} hi", Comment),
                ("let", Keyword),
                ("Foo", Type),
                ("run", Function),
                ("\"x\"", Text),
                ("'y'", Text),
                ("2", Number),
            ],
        );
        is(
            read("fn go<T>() { 1..=9.5 }", "rs"),
            &[
                ("fn", Keyword),
                ("go", Function),
                ("T", Type),
                ("1", Number),
                ("9.5", Number),
            ],
        );
        is(
            read("{\"a\": \"b\", \"c\": true}", "json"),
            &[
                ("\"a\"", Property),
                ("\"b\"", Text),
                ("\"c\"", Property),
                ("true", Keyword),
            ],
        );
        is(
            read("$ cargo test | tee \"$OUT\" # all\necho $HOME", "bash"),
            &[
                ("cargo", Function),
                ("tee", Function),
                ("\"$OUT\"", Text),
                ("# all", Comment),
                ("echo", Function),
                ("$HOME", Property),
            ],
        );
        is(read("+a\n-b\n c", "diff"), &[("+a", Text), ("-b", Keyword)]);
    }

    #[test]
    fn broken_and_unknown_code_is_no_trouble() {
        // Every start of a block, as it streams in, in every family.
        let code = "\"a\\\n'''é /* <!-- \u{1f980} `x` $ # -- <b c='d'>1.5e3 r#\"\\";
        for lang in ["rs", "py", "sh", "json", "sql", "html", "diff", "ts"] {
            for (end, _) in code.char_indices() {
                let all = tokens(&code[..end], lang);
                assert!(all.iter().all(|(a, b, _)| a < b), "{lang} {end}");
                assert!(all.windows(2).all(|w| w[0].1 <= w[1].0), "{lang} {end}");
            }
        }
        assert_eq!(tokens("let a", "text"), []);
        assert_eq!(tokens(&"let a ".repeat(MOST), "rs"), []);
    }
}
