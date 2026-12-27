//! A scratchpad page that the user and agents write at the same time: what a client still has to
//! save, and what a change made elsewhere does to the text in its editor.

use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::ops::Range;
use std::time::{Duration, Instant};

use bunshn_protocol::{MAX_SCRATCH, Request, ScratchPage, ThreadId};
use similar::algorithms::{Capture, Replace, diff_slices_deadline};
use similar::{Algorithm, DiffTag};

/// One page on this device.
pub struct Page {
    /// As its server last said it is.
    kept: ScratchPage,
    /// The text sent there since, with its mark.
    sent: Option<(u64, String)>,
    /// A save or `GetScratch` has no answer yet.
    waiting: bool,
}

impl Page {
    pub fn new(kept: ScratchPage) -> Self {
        Page {
            kept,
            sent: None,
            waiting: false,
        }
    }

    pub fn kept(&self) -> &ScratchPage {
        &self.kept
    }

    /// The request that saves `now`, the text in the editor. `None` when its server has it, or
    /// an answer is still on its way.
    pub fn save(&mut self, thread_id: &ThreadId, now: &str) -> Option<Request> {
        if self.waiting || now == self.kept.text || now.len() > MAX_SCRATCH {
            return None;
        }
        let base = self.kept.version;
        let mark = BuildHasherDefault::<DefaultHasher>::default().hash_one((base, now));
        self.waiting = true;
        self.sent = Some((mark, now.to_owned()));
        Some(Request::SetScratch {
            thread_id: thread_id.clone(),
            id: Some(self.kept.id),
            text: now.to_owned(),
            base,
            mark,
        })
    }

    /// Is there nothing in `now` that its server may not have?
    pub fn saved(&self, now: &str) -> bool {
        !self.waiting && now == self.kept.text
    }

    /// `GetScratch` was sent. Do that when a save fails too: whether it was taken is only known
    /// from the page as it is then.
    pub fn asked(&mut self) {
        self.waiting = true;
    }

    /// The answer is here; give the page in it to `arrived`.
    pub fn answered(&mut self) {
        self.waiting = false;
    }

    /// The server says the page is `theirs`, and `now` is in the editor here. Returns what to
    /// put there; `None` to leave it.
    pub fn arrived(&mut self, now: &str, theirs: ScratchPage) -> Option<String> {
        if theirs.version <= self.kept.version {
            return None;
        }
        // What both sides last had in common: the text sent from here if it is in `theirs`.
        let sent = self.sent.take().filter(|(mark, _)| *mark == theirs.mark);
        let base = sent.map_or_else(|| self.kept.text.clone(), |(_, text)| text);
        let both = merge(&base, now, &theirs.text);
        self.kept = theirs;
        (both != now).then_some(both)
    }
}

/// Where `new` differs from `old`: lines of both.
fn hunks(old: &[&str], new: &[&str]) -> Vec<(Range<usize>, Range<usize>)> {
    // Two long texts with nothing in common take long; what is found by then is still right,
    // only coarser.
    let end = Instant::now() + Duration::from_millis(100);
    // Not `capture_diff_slices`: the line numbers it gives can be wrong (similar 2.7.0).
    let mut found = Replace::new(Capture::new());
    let Ok(()) = diff_slices_deadline(Algorithm::Myers, &mut found, old, new, Some(end));
    let ops = found.into_inner().into_ops().into_iter();
    ops.filter(|op| op.tag() != DiffTag::Equal)
        .map(|op| (op.old_range(), op.new_range()))
        .collect()
}

/// Put two changes of `base` into one text. Where both touch the same lines, both versions stay:
/// `ours` and then `theirs`.
fn merge(base: &str, ours: &str, theirs: &str) -> String {
    let [base, ours, theirs] = [base, ours, theirs].map(|t| t.split('\n').collect::<Vec<_>>());
    // Where as many lines came as went, each stands for its own: only those that both changed
    // are there twice.
    let lines = |new: &[&str]| {
        let mut out = Vec::new();
        for (from, to) in hunks(&base, new) {
            if from.len() == to.len() {
                out.extend(from.zip(to).map(|(from, to)| (from..from + 1, to..to + 1)));
            } else {
                out.push((from, to));
            }
        }
        out
    };
    let mine = lines(&ours);
    // The line of `ours` where line `at` of `base` is now, after what was added before it.
    let place = |at: usize| {
        let before = mine.iter().filter(|(old, _)| old.end <= at);
        before.fold(at, |at, (old, new)| at + new.len() - old.len())
    };
    let mut out: Vec<&str> = Vec::new();
    let mut next = 0;
    for (old, new) in lines(&theirs) {
        let touching = mine
            .iter()
            .filter(|(m, _)| m.start < old.end && old.start < m.end);
        let same = |(m, to): &(Range<usize>, Range<usize>)| {
            *m == old && ours[to.clone()] == theirs[new.clone()]
        };
        let (at, replaced) = match touching.clone().map(|(m, _)| m.end).max() {
            None => (place(old.start), old.len()),
            // Both did the same.
            Some(_) if touching.clone().any(same) => continue,
            Some(end) => (place(end.max(old.end)), 0),
        };
        out.extend(&ours[next..at]);
        out.extend(&theirs[new]);
        next = at + replaced;
    }
    out.extend(&ours[next..]);
    out.join("\n")
}

/// What differs between two texts, in bytes of both.
fn changes(old: &str, new: &str) -> Vec<(Range<usize>, Range<usize>)> {
    let [olds, news] = [old, new].map(|t| t.split('\n').collect::<Vec<_>>());
    // A line comes with the break before it, so that one added below the cursor's is after it.
    let bytes = |text: &str, all: &[&str], lines: Range<usize>| {
        let start = |line: usize| all[..line].iter().map(|l| l.len() + 1).sum::<usize>();
        let before = usize::from(lines.start > 0);
        start(lines.start) - before..(start(lines.end) - before).min(text.len())
    };
    let hunks = hunks(&olds, &news).into_iter().map(|(from, to)| {
        let (from, to) = (bytes(old, &olds, from), bytes(new, &news, to));
        let (was, is) = (&old[from.clone()], &new[to.clone()]);
        let head = same(was.chars(), is.chars());
        let tail = same(was[head..].chars().rev(), is[head..].chars().rev());
        (
            from.start + head..from.end - tail,
            to.start + head..to.end - tail,
        )
    });
    hunks.collect()
}

/// How many bytes two texts have in common before they differ.
fn same(a: impl Iterator<Item = char>, b: impl Iterator<Item = char>) -> usize {
    let same = a.zip(b).take_while(|(a, b)| a == b);
    same.map(|(c, _)| c.len_utf8()).sum()
}

/// The one replacement that turns `old` into `new`, in bytes of both; `None` when they are the
/// same.
pub fn replacement(old: &str, new: &str) -> Option<(Range<usize>, Range<usize>)> {
    let all = changes(old, new);
    let ((from, to), (from_end, to_end)) = (all.first()?, all.last()?);
    Some((from.start..from_end.end, to.start..to_end.end))
}

/// Where the cursor at byte `at` of `old` is in `new`.
pub fn follow(old: &str, new: &str, at: usize) -> usize {
    let changes = changes(old, new).into_iter();
    let before = changes.take_while(|(from, _)| from.start < at).last();
    before.map_or(at, |(from, to)| at.saturating_sub(from.end) + to.end)
}

/// Where `new` has words that `old` did not, in bytes of `new`: what to point out after an
/// agent's change.
pub fn added(old: &str, new: &str) -> Vec<Range<usize>> {
    let part = |c: &char| c.is_alphanumeric();
    let words = changes(old, new).into_iter().filter_map(|(_, to)| {
        let text = new[to.clone()].trim();
        let start = to.end - new[to.clone()].trim_start().len();
        let end = start + text.len();
        let before = new[..start].chars().rev().take_while(part);
        let after = new[end..].chars().take_while(part);
        let [before, after] = [before.collect::<String>(), after.collect()].map(|t| t.len());
        (!text.is_empty()).then(|| start - before..end + after)
    });
    words.collect()
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    #[test]
    fn both_changes_stay_and_the_cursor_with_its_word() {
        // `|` is the cursor.
        let case = |base: &str, ours: &str, theirs: &str| {
            let at = ours.find('|').unwrap();
            let ours = ours.replace('|', "");
            let mut text = merge(base, &ours, theirs);
            if let Some((from, to)) = replacement(&ours, &text) {
                let mut put = ours.clone();
                put.replace_range(from, &text[to]);
                assert_eq!(put, text);
            }
            text.insert(follow(&ours, &text, at), '|');
            text
        };
        let plan = "# Plan\n\none\n\ntwo\n";
        assert_eq!(
            case(
                plan,
                "# Plan\n\none\n\ntwo more|\n",
                "# New plan\n\nhalf\none\n\ntwo\n"
            ),
            "# New plan\n\nhalf\none\n\ntwo more|\n"
        );
        // The same line: both versions stay, and the rest of the change is taken.
        assert_eq!(
            case(
                plan,
                "# Plan\n\none!|\n\ntwo\n",
                "# Plan\n\nONE\n\ntwo\nthree\n"
            ),
            "# Plan\n\none!|\nONE\n\ntwo\nthree\n"
        );
        // Of several lines in a row only the one that both changed is there twice.
        assert_eq!(
            case(
                "- [ ] a\n- [ ] b\n- [ ] c",
                "- [ ] a\n- [x] b|\n- [ ] c",
                "- [x] a\n- [ ] b2\n- [x] c"
            ),
            "- [x] a\n- [x] b|\n- [ ] b2\n- [x] c"
        );
        // Both did the same, or one of them took the line out.
        assert_eq!(case("a\nb", "a\nB|", "a\nB"), "a\nB|");
        assert_eq!(case("a\nb\nc", "a\nb!|\nc", "a\nc"), "a\nb!|\nc");
        assert_eq!(case("a\nb\nc", "a|\nc", "a\nB\nc"), "a|\nB\nc");
        // A line in what the agent wrote anew.
        assert_eq!(case("a\nb\nc", "a\nb!|\nc", "x"), "a\nb!|\nc\nx");
        // Both write on an empty page, or at the end.
        assert_eq!(case("", "mine|", "# Plan"), "mine|\n# Plan");
        assert_eq!(case("a\n", "a\nmine|", "a\ntheirs\n"), "a\ntheirs\nmine|");
        assert_eq!(case("a", "a\nmine|", "a\ntheirs"), "a\nmine|\ntheirs");
        // What changes around the cursor does not move it to another word.
        assert_eq!(case("a\nb c", "a\nb| c", "x\na\nb cd"), "x\na\nb| cd");
        assert_eq!(case("a\nb", "a|\nb", "a\nx\nb"), "a|\nx\nb");
        assert_eq!(case("a b", "a b|", "a b c"), "a b| c");
        assert_eq!(case("a\nb\nc", "a\nb|\nc", "a\nc"), "a|\nc");
        assert_eq!(case("a\nbé", "a\nbé|", "a\nb"), "a\nb|");
    }

    #[test]
    fn new_words_are_pointed_out() {
        let new = |old: &str, new: &str| -> Vec<String> {
            let found = added(old, new);
            found.into_iter().map(|r| new[r].to_owned()).collect()
        };
        assert_eq!(new("a b c\n", "a bé c\n"), ["bé"]);
        assert_eq!(new("one\ntwo", "one\nand a half\ntwo"), ["and a half"]);
        assert_eq!(new("- [ ] a", "- [x] a"), ["x"]);
        assert_eq!(new("a b c", "a c"), [""; 0]);
        assert_eq!(new("", "# Hi\n"), ["# Hi"]);
    }

    /// An app and its connection: what is on its way to the server and back.
    struct Device {
        page: Page,
        now: String,
        cursor: usize,
        up: VecDeque<Request>,
        /// With whether it answers a save.
        down: VecDeque<(bool, ScratchPage)>,
    }

    impl Device {
        fn hear(&mut self, answer: bool, theirs: ScratchPage) {
            if answer {
                self.page.answered();
            }
            if let Some(both) = self.page.arrived(&self.now, theirs) {
                self.cursor = follow(&self.now, &both, self.cursor);
                self.now = both;
            }
        }
    }

    /// Two devices with slow connections that drop, and an agent that writes on the server, in
    /// many random orders: all end with the same text. When the user types on one of them only,
    /// all of it is there once, unless the user or the agent deleted it after.
    #[test]
    fn everyone_ends_with_the_same_page_and_nothing_typed_is_lost() {
        for seed in 1..=3000u64 {
            let mut rng = seed;
            let mut pick = |n: usize| {
                rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
                (rng >> 33) as usize % n
            };
            let me = ThreadId("t".into());
            let mut server = ScratchPage {
                id: 1,
                text: "a\n\nb\nc\n".into(),
                version: 1,
                by: None,
                mark: 0,
            };
            let mut last = server.clone();
            let mut devices = [(); 2].map(|()| Device {
                page: Page::new(server.clone()),
                now: server.text.clone(),
                cursor: 0,
                up: VecDeque::new(),
                down: VecDeque::new(),
            });
            // Every key types another letter, so that each can be followed.
            let mut letters = (0x4e00..).filter_map(char::from_u32);
            let (mut typed, mut deleted) = (String::new(), String::new());
            let alone = seed % 2 == 0;
            for step in 0..400 {
                // The last steps only deliver what is on its way.
                let (d, act) = (pick(2), pick(if step < 120 { 13 } else { 6 }));
                let mut changed = false;
                let before = server.clone();
                match act {
                    0 | 1 => {
                        let d = &mut devices[d];
                        d.up.extend(d.page.save(&me, &d.now));
                    }
                    2 | 3 => {
                        if let Some(Request::SetScratch {
                            text, base, mark, ..
                        }) = devices[d].up.pop_front()
                        {
                            changed = base == server.version;
                            if changed {
                                (server.text, server.by, server.mark) = (text, None, mark);
                            }
                            server.version += u64::from(changed);
                            devices[d].down.push_back((true, server.clone()));
                        }
                    }
                    4 | 5 => {
                        if let Some((answer, page)) = devices[d].down.pop_front() {
                            devices[d].hear(answer, page);
                        }
                    }
                    // The connection drops and comes back. What it hears of a change can be
                    // older than the answer.
                    6 => {
                        devices[d].up.clear();
                        devices[d].page.asked();
                        devices[d].down = [(true, server.clone()), (false, last.clone())].into();
                    }
                    7 | 8 => {
                        // The agent adds, replaces or takes out a line.
                        let mut lines: Vec<String> =
                            server.text.split('\n').map(Into::into).collect();
                        let at = pick(lines.len());
                        let new = letters.next().unwrap().to_string();
                        match pick(3) {
                            0 => lines.insert(at, new),
                            1 => deleted.push_str(&std::mem::replace(&mut lines[at], new)),
                            _ => deleted.push_str(&lines.remove(at)),
                        }
                        server.text = lines.join("\n");
                        server.version += 1;
                        server.by = Some(me.clone());
                        changed = true;
                    }
                    _ if alone && d == 1 => {}
                    // The user types, or takes a letter back, somewhere.
                    _ => {
                        let d = &mut devices[d];
                        if pick(3) == 0 {
                            let all = d.now.char_indices().map(|(i, _)| i).chain([d.now.len()]);
                            let all: Vec<usize> = all.collect();
                            d.cursor = all[pick(all.len())];
                        }
                        if act == 9 {
                            if let Some(c) = d.now[..d.cursor].chars().next_back() {
                                d.cursor -= c.len_utf8();
                                deleted.push(d.now.remove(d.cursor));
                            }
                        } else {
                            let new = if act == 10 {
                                '\n'
                            } else {
                                letters.next().unwrap()
                            };
                            typed.extend(Some(new).filter(|c| *c != '\n'));
                            d.now.insert(d.cursor, new);
                            d.cursor += new.len_utf8();
                        }
                    }
                }
                if changed {
                    last = before;
                    for d in &mut devices {
                        d.down.push_back((false, server.clone()));
                    }
                }
            }
            let [a, b] = &devices;
            assert_eq!(
                (&a.now, &b.now),
                (&server.text, &server.text),
                "seed {seed}"
            );
            let mut once: Vec<char> = server.text.chars().filter(|c| *c != '\n').collect();
            let all = once.len();
            once.sort_unstable();
            once.dedup();
            assert!(!alone || once.len() == all, "seed {seed}: twice {server:?}");
            let there = |c| server.text.contains(c) || deleted.contains(c);
            assert!(
                !alone || typed.chars().all(there),
                "seed {seed}: {typed} {server:?}"
            );
        }
    }
}
