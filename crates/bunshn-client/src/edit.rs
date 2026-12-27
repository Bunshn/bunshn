//! A file that the user edits while an agent, or another device, may write it too: what is not
//! saved yet, and what a change made elsewhere does to the text in the editor. Lines end in `\n`
//! here, whatever they end in on the disk: the server keeps that (`files.rs`).

use std::ops::Range;

use crate::scratch::hunks;

/// A merged file, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    /// Lines that are settled.
    Lines(Vec<String>),
    /// Both changed the same lines.
    Clash {
        ours: Vec<String>,
        theirs: Vec<String>,
    },
}

/// What to keep of a place that both changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keep {
    Ours,
    Both,
    Theirs,
}

/// Where a clash stands in the text that shows both: its first line, and how many are whose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub line: usize,
    pub ours: usize,
    pub theirs: usize,
}

fn lines(text: &str) -> Vec<&str> {
    text.split('\n').collect()
}

fn owned(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|l| (*l).to_owned()).collect()
}

/// One side's change: lines of `base`, and what they became.
type Hunk = (Range<usize>, Range<usize>);

/// Is `b` a change of the lines that `a` changes? Something added right before or after them is
/// not, but two texts added at the same place are.
fn touch((a, _): &Hunk, (b, _): &Hunk) -> bool {
    a.start < b.end && b.start < a.end || a.is_empty() && a == b
}

/// Put two changes of `base` together. Where both changed the same lines, both stay apart.
pub fn merge(base: &str, ours: &str, theirs: &str) -> Vec<Part> {
    let sides = [ours, theirs].map(lines);
    let base = lines(base);
    let mut all: Vec<(usize, Hunk)> = Vec::new();
    for (side, text) in sides.iter().enumerate() {
        all.extend(hunks(&base, text).into_iter().map(|h| (side, h)));
    }
    // What is added before a line comes before what became of that line.
    all.sort_by_key(|(_, (old, _))| (old.start, old.end));
    let mut all = all.into_iter().peekable();
    let (mut parts, mut settled) = (Vec::new(), Vec::new());
    // The next line of `base` and of each side that is not in the result yet.
    let (mut at, mut next) = (0, [0; 2]);
    while let Some(first) = all.next() {
        let start = first.1.0.start;
        settled.extend(owned(&base[at..start]));
        next = next.map(|n| n + start - at);
        // With all that touches it, and what touches that.
        let mut region = vec![first];
        while let Some(more) =
            all.next_if(|(side, h)| region.iter().any(|(s, r)| s != side && touch(r, h)))
        {
            region.push(more);
        }
        let end = region.iter().map(|(_, (old, _))| old.end).max();
        let end = end.unwrap_or(start);
        let is = [0, 1].map(|side| {
            let last = region.iter().rfind(|(s, _)| *s == side);
            let to = last.map_or(next[side] + end - start, |(_, (old, new))| {
                new.end + end - old.end
            });
            let is = &sides[side][next[side]..to];
            next[side] = to;
            (last.is_some(), is)
        });
        at = end;
        match is {
            [(true, a), (true, b)] if a != b => {
                // Lines that both have now are settled.
                let alike = |(a, b): &(&&str, &&str)| a == b;
                let head = a.iter().zip(b).take_while(alike).count();
                let (common, a, b) = (&a[..head], &a[head..], &b[head..]);
                let tail = a.iter().rev().zip(b.iter().rev());
                let tail = tail.take_while(alike).count();
                settled.extend(owned(common));
                if !settled.is_empty() {
                    parts.push(Part::Lines(std::mem::take(&mut settled)));
                }
                parts.push(Part::Clash {
                    ours: owned(&a[..a.len() - tail]),
                    theirs: owned(&b[..b.len() - tail]),
                });
                settled.extend(owned(&a[a.len() - tail..]));
            }
            [(true, a), _] => settled.extend(owned(a)),
            [_, (_, b)] => settled.extend(owned(b)),
        }
    }
    settled.extend(owned(&base[at..]));
    if !settled.is_empty() {
        parts.push(Part::Lines(settled));
    }
    parts
}

/// The text of `parts`, with both versions where they clash, and where those are.
pub fn shown(parts: &[Part]) -> (String, Vec<Place>) {
    let (mut all, mut places) = (Vec::new(), Vec::new());
    for p in parts {
        match p {
            Part::Lines(l) => all.extend(l.iter().map(String::as_str)),
            Part::Clash { ours, theirs } => {
                places.push(Place {
                    line: all.len(),
                    ours: ours.len(),
                    theirs: theirs.len(),
                });
                all.extend(ours.iter().chain(theirs).map(String::as_str));
            }
        }
    }
    (all.join("\n"), places)
}

/// The file as its server last said it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Base {
    /// `None`: it was deleted there.
    pub version: Option<String>,
    pub text: String,
}

/// Both versions of a file, until the user has chosen.
#[derive(Debug, Clone)]
pub struct Clash {
    /// What the user had typed, on [`Edit::base`].
    ours: String,
    theirs: Base,
    parts: Vec<Part>,
}

/// One open file on this device.
#[derive(Debug, Clone, Default)]
pub struct Edit {
    base: Base,
    /// Sent to be saved, without an answer yet.
    sent: Option<String>,
    /// A save has no answer yet.
    waiting: bool,
    clash: Option<Clash>,
}

/// What a change made elsewhere does to the text in the editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Arrived {
    /// Nothing.
    Same,
    /// This is the text now; it may still have to be saved.
    Text(String),
    /// Both changed the same lines: [`Edit::clash`] has them, and nothing can be typed or saved
    /// until the user has chosen.
    Clash,
}

/// `text` with the line ends that this module and the editor have.
pub fn plain(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// `new`, whose lines end in `\n`, with the line ends of `old`: a line that was there keeps its
/// own, and a new one gets that of the line it replaces or follows.
pub fn keep_ends(old: &str, new: &str) -> String {
    let (mut was, mut crlf) = (lines(old), Vec::new());
    let last = was.len() - 1;
    for line in &mut was[..last] {
        let bare = line.strip_suffix('\r');
        crlf.push(bare.is_some());
        *line = bare.unwrap_or(line);
    }
    if !crlf.contains(&true) {
        return new.to_owned();
    }
    let now = lines(new);
    // The line of `old` that each line of `new` comes from.
    let mut from: Vec<Option<usize>> = Vec::with_capacity(now.len());
    let mut at = 0;
    for (o, n) in hunks(&was, &now) {
        from.extend((at..o.start).map(Some));
        from.extend(
            n.zip(o.clone().map(Some).chain(std::iter::repeat(None)))
                .map(|(_, o)| o),
        );
        at = o.end;
    }
    from.extend((at..was.len()).map(Some));
    let mut out = String::with_capacity(new.len() + now.len());
    let mut before = crlf[0];
    for (n, line) in now.iter().enumerate() {
        out.push_str(line);
        if n + 1 < now.len() {
            before = from[n].and_then(|o| crlf.get(o).copied()).unwrap_or(before);
            out.push_str(if before { "\r\n" } else { "\n" });
        }
    }
    out
}

impl Edit {
    pub fn new(base: Base) -> Self {
        Edit {
            base,
            ..Edit::default()
        }
    }

    pub fn base(&self) -> &Base {
        &self.base
    }

    /// Is there something in `now` that the server may not have?
    pub fn unsaved(&self, now: &str) -> bool {
        self.clash.is_some() || self.base.version.is_none() || now != self.base.text
    }

    pub fn waiting(&self) -> bool {
        self.waiting
    }

    /// The text to save, and the version it is based on (`None`: the file is to be made again).
    /// `None` when there is nothing to save, or not yet.
    pub fn save(&mut self, now: &str) -> Option<(Option<String>, String)> {
        if self.waiting || self.clash.is_some() || !self.unsaved(now) {
            return None;
        }
        self.waiting = true;
        self.sent = Some(now.to_owned());
        Some((self.base.version.clone(), now.to_owned()))
    }

    /// The text sent is saved.
    pub fn saved(&mut self, version: String) {
        self.waiting = false;
        if let Some(text) = self.sent.take() {
            self.base = Base {
                version: Some(version),
                text,
            };
        }
    }

    /// The save has another answer, or none. It may have been taken all the same: `arrived` knows
    /// the text sent by itself.
    pub fn failed(&mut self) {
        self.waiting = false;
    }

    /// The file is gone. What is in the editor stays, and can be saved again.
    pub fn gone(&mut self) {
        self.waiting = false;
        self.sent = None;
        if let Some(c) = self.clash.take() {
            self.base.text = c.ours;
        }
        self.base.version = None;
    }

    /// The server says that the file is `theirs`, and `now` is in the editor. Not while a save
    /// waits for its answer: ask again after it.
    pub fn arrived(&mut self, now: &str, theirs: Base) -> Arrived {
        let ours = match self.clash.take() {
            Some(c) if c.theirs == theirs => {
                self.clash = Some(c);
                return Arrived::Same;
            }
            // Changed again before the user has chosen: from the start.
            Some(c) => c.ours,
            None => now.to_owned(),
        };
        if let Some(sent) = self.sent.take().filter(|s| *s == theirs.text) {
            self.base.text = sent;
        }
        let parts = merge(&self.base.text, &ours, &theirs.text);
        let (text, places) = shown(&parts);
        if !places.is_empty() {
            self.clash = Some(Clash {
                ours,
                theirs,
                parts,
            });
            return Arrived::Clash;
        }
        self.base = theirs;
        match text == now {
            true => Arrived::Same,
            false => Arrived::Text(text),
        }
    }

    /// The text that shows both versions, and where they clash.
    pub fn clash(&self) -> Option<(String, Vec<Place>)> {
        self.clash.as_ref().map(|c| shown(&c.parts))
    }

    /// The text without the choices that were made since the clash: what to keep on this device.
    pub fn typed<'a>(&'a self, now: &'a str) -> &'a str {
        self.clash.as_ref().map_or(now, |c| &c.ours)
    }

    /// Settle clash `n`. Returns the text of the file once it was the last one.
    pub fn choose(&mut self, n: usize, keep: Keep) -> Option<String> {
        let c = self.clash.as_mut()?;
        let clash = |p: &&mut Part| matches!(p, Part::Clash { .. });
        let part = c.parts.iter_mut().filter(clash).nth(n)?;
        if let Part::Clash { ours, theirs } = part {
            let lines = match keep {
                Keep::Ours => std::mem::take(ours),
                Keep::Theirs => std::mem::take(theirs),
                Keep::Both => [std::mem::take(ours), std::mem::take(theirs)].concat(),
            };
            *part = Part::Lines(lines);
        }
        let (text, places) = shown(&c.parts);
        if !places.is_empty() {
            return None;
        }
        self.base = self.clash.take()?.theirs;
        Some(text)
    }
}

/// Where line `line` of `old` is in `new`, for the cursor to stay at its text.
pub fn moved(old: &str, new: &str, line: usize) -> usize {
    let mut at = line;
    for (o, n) in hunks(&lines(old), &lines(new)) {
        if o.end <= line {
            at = at + n.len() - o.len();
        } else if o.start <= line {
            return n.start + (line - o.start).min(n.len().saturating_sub(1));
        } else {
            break;
        }
    }
    at
}

/// The lines of `now` that are not in `base`, by their number.
pub fn changed(base: &str, now: &str) -> Vec<Range<usize>> {
    let found = hunks(&lines(base), &lines(now)).into_iter();
    found
        .map(|(_, new)| new)
        .filter(|r| !r.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_found_where_it_moved_to() {
        let old = "a\nb\nc\nd";
        assert_eq!(moved(old, "x\ny\na\nb\nc\nd", 2), 4);
        assert_eq!(moved(old, "a\nc\nd", 2), 1);
        assert_eq!(moved(old, "a\nb\nc\nd\ne", 2), 2);
        assert_eq!(moved(old, "a\nb\nX\nd", 2), 2);
        assert_eq!(moved("a", "", 0), 0);
    }

    fn base(version: &str, text: &str) -> Base {
        Base {
            version: Some(version.into()),
            text: text.into(),
        }
    }

    #[test]
    fn changes_of_other_lines_are_put_together() {
        let whole = |b: &str, o: &str, t: &str| {
            let (text, places) = shown(&merge(b, o, t));
            assert_eq!(places, [], "{b:?} {o:?} {t:?}");
            text
        };
        assert_eq!(whole("a\nb\nc\n", "A\nb\nc\n", "a\nb\nC\n"), "A\nb\nC\n");
        // Lines beside each other, and lines added beside a changed one.
        assert_eq!(whole("a\nb\n", "A\nb\n", "a\nB\n"), "A\nB\n");
        assert_eq!(whole("a\nb\n", "a\nB\n", "a\nx\nb\n"), "a\nx\nB\n");
        assert_eq!(whole("a\nb\n", "A\nb\n", "a\nx\nb\n"), "A\nx\nb\n");
        assert_eq!(whole("a\nb\n", "a\nx\nb\n", "a\nB\n"), "a\nx\nB\n");
        // Both made the same change.
        assert_eq!(whole("a\nb\nc", "a\nX\nc", "a\nX\nc\nd"), "a\nX\nc\nd");
        // Only what differs is asked about.
        let (text, places) = shown(&merge("a\nb\nc", "a\nX\n1\nc", "a\nX\n2\nc"));
        assert_eq!((text.as_str(), places[0].line), ("a\nX\n1\n2\nc", 2));
    }

    #[test]
    fn both_versions_of_the_same_line_stand_until_the_user_chooses() {
        let mut e = Edit::new(base("1", "a\nb\nc\n"));
        assert_eq!(
            e.arrived("a\nmine\nc\n", base("2", "a\ntheirs\nmore\nc\nd\n")),
            Arrived::Clash
        );
        let (text, places) = e.clash().unwrap();
        assert_eq!(text, "a\nmine\ntheirs\nmore\nc\nd\n");
        let place = Place {
            line: 1,
            ours: 1,
            theirs: 2,
        };
        assert_eq!(places, [place]);
        assert_eq!(e.save(&text), None, "nothing is written before the choice");
        assert_eq!(e.typed(&text), "a\nmine\nc\n");
        for (keep, is) in [
            (Keep::Ours, "a\nmine\nc\nd\n"),
            (Keep::Both, "a\nmine\ntheirs\nmore\nc\nd\n"),
            (Keep::Theirs, "a\ntheirs\nmore\nc\nd\n"),
        ] {
            let mut e = e.clone();
            assert_eq!(e.choose(0, keep).as_deref(), Some(is));
            assert_eq!(e.unsaved(is), keep != Keep::Theirs);
            let sent = e.save(is).map(|(version, _)| version);
            assert_eq!(sent, (keep != Keep::Theirs).then(|| Some("2".into())));
        }
        // They change it back before the choice: nothing is left to choose.
        assert_eq!(
            e.arrived(&text, base("3", "a\nb\nc\nd\n")),
            Arrived::Text("a\nmine\nc\nd\n".into())
        );
    }

    #[test]
    fn typing_goes_on_while_a_save_is_on_its_way() {
        let mut e = Edit::new(base("1", "a\n"));
        assert_eq!(e.save("ab\n"), Some((Some("1".into()), "ab\n".into())));
        assert_eq!(e.save("abc\n"), None, "one at a time");
        e.saved("2".into());
        assert!(e.unsaved("abc\n"));
        assert_eq!(e.save("abc\n"), Some((Some("2".into()), "abc\n".into())));
        // The answer is lost, though it was saved: what was typed since is no clash.
        e.failed();
        assert_eq!(e.arrived("abcd\n", base("3", "abc\n")), Arrived::Same);
        assert_eq!(e.save("abcd\n"), Some((Some("3".into()), "abcd\n".into())));
    }

    #[test]
    fn a_deleted_file_keeps_its_text() {
        let mut e = Edit::new(base("1", "a\n"));
        e.gone();
        assert!(e.unsaved("a\n"));
        assert_eq!(e.save("a\n"), Some((None, "a\n".into())));
        e.saved("2".into());
        assert!(!e.unsaved("a\n"));
    }

    #[test]
    fn every_line_keeps_its_end() {
        assert_eq!(keep_ends("a\nb\n", "a\nc\n"), "a\nc\n");
        assert_eq!(
            keep_ends("a\r\nb\r\n", "a\nx\nb\nc\n"),
            "a\r\nx\r\nb\r\nc\r\n"
        );
        // A mixed file, without an end at its last line.
        assert_eq!(
            keep_ends("a\r\nb\nc\r\nd", "a\nB\nc\nd\ne"),
            "a\r\nB\nc\r\nd\r\ne"
        );
        assert_eq!(keep_ends("a\r\nb\nc\n", "b\nc\n"), "b\nc\n");
        // A `\r` that is not part of a line's end stays.
        for whole in ["a\r\r\nb\rc\r\n\r", "\r\n", "\n\r\n"] {
            assert_eq!(keep_ends(whole, &plain(whole)), whole);
        }
    }

    /// Random pairs of changes: every line that a side added is in the result or in a clash, once
    /// for each time it was added; a line that a side deleted is only there in a clash; and the
    /// order of each side stays.
    #[test]
    fn no_line_of_either_side_is_lost() {
        for seed in 1..=20_000u64 {
            let mut rng = seed;
            let mut pick = |n: usize| {
                rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
                (rng >> 33) as usize % n
            };
            let start: Vec<String> = (0..pick(9)).map(|i| format!("b{i}")).collect();
            let mut change = |side: &str| {
                let mut l = start.clone();
                for n in 0..pick(5) {
                    let at = pick(l.len() + 1);
                    match pick(3) {
                        0 => l.insert(at, format!("{side}{n}")),
                        _ if at == l.len() => {}
                        1 => l[at] = format!("{side}{n}"),
                        _ => drop(l.remove(at)),
                    }
                }
                l
            };
            let (ours, theirs) = (change("o"), change("t"));
            let [b, o, t] = [&start, &ours, &theirs].map(|l| l.join("\n"));
            let parts = merge(&b, &o, &t);
            // Lines of one side: the settled ones and its half of each clash.
            let half = |mine: bool| -> Vec<&String> {
                let lines = parts.iter().flat_map(|p| match p {
                    Part::Lines(l) => l,
                    Part::Clash { ours, theirs } => match mine {
                        true => ours,
                        false => theirs,
                    },
                });
                lines.collect()
            };
            for (mine, side, all) in [(true, "o", &ours), (false, "t", &theirs)] {
                let of = |l: &&String| l.starts_with(side);
                let is: Vec<_> = half(mine).into_iter().filter(of).collect();
                let was: Vec<_> = all.iter().filter(of).collect();
                assert_eq!(is, was, "seed {seed}: {b:?} {o:?} {t:?} {parts:?}");
            }
            let settled = parts.iter().filter_map(|p| match p {
                Part::Lines(l) => Some(l),
                Part::Clash { .. } => None,
            });
            for l in settled.flatten().filter(|l| l.starts_with('b')) {
                assert!(ours.contains(l) && theirs.contains(l), "seed {seed}: {l}");
            }
            // The same whoever is asked first, but for the names.
            let count = |p: &[Part]| p.iter().filter(|p| matches!(p, Part::Clash { .. })).count();
            assert_eq!(count(&parts), count(&merge(&b, &t, &o)), "seed {seed}");
        }
    }
}
