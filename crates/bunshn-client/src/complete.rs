//! What a message box can complete: `/` commands at the start of a prompt, `$` skills and `@` agents
//! anywhere, from the harness's own lists (`Request::ListCommands`). The same in every Bunshn app.

use bunshn_protocol::CommandInfo;

pub const MAX: usize = 50;

/// The `/`, `$` or `@` word ending at `cursor` (a byte offset), if one is being typed. `/` only
/// counts as the first word of the prompt.
pub fn word_at(text: &str, cursor: usize) -> Option<(usize, char, &str)> {
    let before = text.get(..cursor)?;
    let start = before
        .char_indices()
        .rfind(|(_, c)| c.is_whitespace())
        .map_or(0, |(i, c)| i + c.len_utf8());
    let word = &before[start..];
    let sigil = word.chars().next()?;
    match sigil {
        '/' if before[..start].trim().is_empty() => {}
        '$' | '@' => {}
        _ => return None,
    }
    Some((start, sigil, &word[1..]))
}

/// Items with this sigil matching `query`: name prefix first, then anywhere, case-insensitive.
pub fn matches<'a>(list: &'a [CommandInfo], sigil: char, query: &str) -> Vec<&'a CommandInfo> {
    let q = query.to_lowercase();
    let mut hits: Vec<(u8, &CommandInfo)> = list
        .iter()
        .filter(|c| c.text.starts_with(sigil))
        .filter_map(|c| {
            let (name, text) = (c.name.to_lowercase(), c.text[1..].to_lowercase());
            if name.starts_with(&q) || text.starts_with(&q) {
                Some((0, c))
            } else if name.contains(&q) {
                Some((1, c))
            } else {
                None
            }
        })
        .collect();
    hits.sort_by_key(|(rank, _)| *rank);
    hits.into_iter().take(MAX).map(|(_, c)| c).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bunshn_protocol::CommandKind;

    fn info(text: &str) -> CommandInfo {
        CommandInfo {
            name: text[1..].trim_start_matches("agent-").to_owned(),
            description: None,
            kind: CommandKind::Command,
            text: text.to_owned(),
        }
    }

    #[test]
    fn finds_the_word() {
        assert_eq!(word_at("/rev", 4), Some((0, '/', "rev")));
        assert_eq!(word_at("  /rev", 6), Some((2, '/', "rev")));
        assert_eq!(word_at("fix /rev", 8), None);
        assert_eq!(word_at("ask @ex", 7), Some((4, '@', "ex")));
        assert_eq!(word_at("use $p now", 6), Some((4, '$', "p")));
        assert_eq!(word_at("a@b", 3), None);
        assert_eq!(word_at("hi ", 3), None);
    }

    #[test]
    fn ranks_matches() {
        let list = [
            info("/review"),
            info("/pr-review"),
            info("@agent-explore"),
            info("$pdf"),
        ];
        let texts = |s, q| -> Vec<String> {
            matches(&list, s, q)
                .iter()
                .map(|c| c.text.clone())
                .collect()
        };
        assert_eq!(texts('/', "rev"), ["/review", "/pr-review"]);
        assert_eq!(texts('@', "ex"), ["@agent-explore"]);
        assert_eq!(texts('$', ""), ["$pdf"]);
    }
}
