//! GitHub's release list, and the text of a release (`packaging/release/config.mjs` writes it,
//! by hand up to 0.4.0). All of it is from the network and untrusted: bounded, plain lines.

use bunshn_protocol::Version;
use serde_json::Value;

use crate::{Product, Release};

/// Of one release's text, of the lines under one heading, and of one line.
const BODY: usize = 64 << 10;
const LINES: usize = 100;
const LINE: usize = 300;
/// Commit scopes whose lines are not for users. (`desktop` and `mobile` are taken out before the
/// notes are written.)
const INNER: [&str; 8] = [
    "server", "scripts", "ci", "test", "tests", "docs", "build", "chore",
];

/// The version of a published release of `product`.
pub(crate) fn version_of(release: &Value, product: Product) -> Option<Version> {
    if release["draft"].as_bool() == Some(true) {
        return None;
    }
    Version::parse(release["tag_name"].as_str()?.strip_prefix(product.tag())?)
}

/// A page of GitHub's release list. None if it is not one.
pub(crate) fn releases(page: &[u8], product: Product) -> Option<Vec<Release>> {
    let Value::Array(list) = serde_json::from_slice(page).ok()? else {
        return None;
    };
    let of = |r: &Value| {
        let mut release = body(r["body"].as_str().unwrap_or_default());
        release.version = version_of(r, product)?.to_string();
        release.date = date(r["published_at"].as_str().unwrap_or_default());
        Some(release)
    };
    Some(list.iter().filter_map(of).collect())
}

fn date(at: &str) -> String {
    let Some(day) = at.get(..10) else {
        return String::new();
    };
    let good = day.bytes().enumerate().all(|(i, b)| match i {
        4 | 7 => b == b'-',
        _ => b.is_ascii_digit(),
    });
    if good { day.to_owned() } else { String::new() }
}

/// The lines under the headings that are for users; everything else (downloads, the protocol, the
/// compare link) is left out.
pub(crate) fn body(text: &str) -> Release {
    let mut end = text.len().min(BODY);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut release = Release::default();
    let mut heading = None;
    // The item being read: it may go on over several lines.
    let mut item: Option<String> = None;
    let mut done = |item: &mut Option<String>, heading: Option<usize>| {
        let (Some(text), Some(heading)) = (item.take(), heading) else {
            return;
        };
        let lines = [&mut release.new, &mut release.fixed, &mut release.faster]
            .into_iter()
            .nth(heading)
            .expect("three headings");
        let scope = text.strip_prefix("**").and_then(|t| t.split_once(":**"));
        if scope.is_some_and(|(scope, _)| INNER.contains(&scope)) {
            return;
        }
        let line = clean(&text);
        if !line.is_empty() && lines.len() < LINES {
            lines.push(line);
        }
    };
    for line in text[..end].lines() {
        let bullet = line.strip_prefix("* ").or_else(|| line.strip_prefix("- "));
        if let Some(bullet) = bullet {
            done(&mut item, heading);
            item = Some(bullet.to_owned());
        } else if let Some(more) = line.strip_prefix("  ")
            && let Some(item) = &mut item
            && !more.trim_start().starts_with(['*', '-'])
        {
            item.push(' ');
            item.push_str(more.trim());
        } else {
            done(&mut item, heading);
            if line.starts_with('#') {
                heading = match line.trim_start_matches('#').trim() {
                    "Features" | "Added" | "Changed" => Some(0),
                    "Bug Fixes" | "Fixed" | "Security" => Some(1),
                    "Performance Improvements" => Some(2),
                    _ => None,
                };
            }
        }
    }
    done(&mut item, heading);
    release
}

/// One change as a plain line: no commit ids, issue numbers, links, pictures or marks.
fn clean(item: &str) -> String {
    let mut item = item;
    for refs in [", closes [", ", closes #"] {
        item = item.split(refs).next().unwrap_or(item);
    }
    let mut item = item.trim_end();
    // " ([35f9078](url))" and " (#38)" at the end, any number of them.
    while item.ends_with(')')
        && let Some(open) = item.rfind(" (")
    {
        let inner = &item[open + 2..item.len() - 1];
        let id = match inner.strip_prefix('[') {
            Some(link) => link.split(']').next().unwrap_or_default(),
            None => inner,
        };
        let hex = id.len() >= 7 && id.bytes().all(|b| b.is_ascii_hexdigit());
        let issue = id
            .strip_prefix('#')
            .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()));
        if !(hex && inner.starts_with('[') || issue) {
            break;
        }
        item = item[..open].trim_end();
    }
    let text = unlink(item).replace("**", "").replace('`', "");
    // Controls, and what reorders or hides text.
    let shown = |c: char| {
        !c.is_control()
            && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
    };
    let words: Vec<&str> = text.split_whitespace().collect();
    let text: String = words.join(" ").chars().filter(|c| shown(*c)).collect();
    match text.char_indices().nth(LINE) {
        Some((at, _)) => format!("{}…", text[..at].trim_end()),
        None => text,
    }
}

/// `[words](address)` is its words, and a picture is nothing.
fn unlink(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let link = rest[open..].find("](").and_then(|mid| {
            let close = rest[open + mid..].find(')')?;
            Some((open + mid, open + mid + close))
        });
        let Some((mid, close)) = link else {
            break;
        };
        let picture = rest[..open].ends_with('!');
        out.push_str(&rest[..open - usize::from(picture)]);
        if !picture {
            out.push_str(&rest[open + 1..mid]);
        }
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    out
}
