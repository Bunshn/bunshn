//! How a computer is shown: an icon and a colour. Its server keeps what the user chose
//! (`Request::SetComputerLook`); without a choice both follow from the server's certificate. No two
//! computers of a list get the same icon while there are others. Clients with the same computers
//! show them the same, in whatever order they list them.

use bunshn_protocol::ComputerLook;

/// The icons to choose from, by their Lucide names. Append only: servers keep the names.
pub const ICONS: [&str; 12] = [
    "laptop",
    "monitor",
    "server",
    "cpu",
    "pc-case",
    "hard-drive",
    "terminal",
    "house",
    "cloud",
    "gamepad-2",
    "box",
    "rocket",
];
/// The first of them, which say "a computer": only these are defaults while one is free.
const PLAIN: usize = 6;

/// The colours to choose from; each client has its own tone of them, for light and for dark.
pub const COLOURS: [&str; 7] = ["blue", "yellow", "violet", "teal", "pink", "green", "red"];
/// Red and green also say how something stands: no defaults while another is free.
const CALM: usize = 5;

/// Names out of `ICONS` and `COLOURS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Look {
    pub icon: &'static str,
    pub colour: &'static str,
}

/// The looks of the computers of a list, in its order, each with its `seed`. What was chosen comes
/// first. Of two that would get the same icon, the one with the higher seed gets another.
pub fn looks(list: &[(&ComputerLook, &str)]) -> Vec<Look> {
    let icons = pick(list, &ICONS, PLAIN, true, |l| l.icon.as_deref());
    let colours = pick(list, &COLOURS, CALM, false, |l| l.colour.as_deref());
    let both = icons.into_iter().zip(colours);
    both.map(|(icon, colour)| Look { icon, colour }).collect()
}

fn pick(
    list: &[(&ComputerLook, &str)],
    all: &[&'static str],
    first: usize,
    apart: bool,
    chosen: impl Fn(&ComputerLook) -> Option<&str>,
) -> Vec<&'static str> {
    let mut turn: Vec<usize> = (0..list.len()).collect();
    turn.sort_by_cached_key(|i| list[*i].1.to_ascii_lowercase());
    let mut taken: Vec<Option<&'static str>> = vec![None; list.len()];
    for &i in &turn {
        let known = chosen(list[i].0).and_then(|c| all.iter().copied().find(|a| *a == c));
        taken[i] = known.filter(|k| !apart || !taken.contains(&Some(*k)));
    }
    for i in turn {
        if taken[i].is_none() {
            let start = hash(list[i].1) as usize % first;
            let order = (0..first).map(|n| (start + n) % first);
            let mut order = order.chain(first..all.len()).map(|n| all[n]);
            let free = order.find(|a| !taken.contains(&Some(*a)));
            taken[i] = Some(free.unwrap_or(all[start]));
        }
    }
    taken.into_iter().flatten().collect()
}

/// FNV-1a: it must never change, or the defaults would.
fn hash(seed: &str) -> u32 {
    seed.bytes().fold(0x811c_9dc5, |h, b| {
        (h ^ u32::from(b.to_ascii_lowercase())).wrapping_mul(0x0100_0193)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chosen(icon: &str, colour: &str) -> ComputerLook {
        let name = |n: &str| (!n.is_empty()).then(|| n.to_owned());
        ComputerLook {
            icon: name(icon),
            colour: name(colour),
        }
    }

    #[test]
    fn every_client_has_the_same_defaults_and_no_icon_twice() {
        let none = ComputerLook::default();
        let seeds: Vec<String> = (0..ICONS.len()).map(|n| format!("{n:02x}ab")).collect();
        let list: Vec<_> = seeds.iter().map(|s| (&none, s.as_str())).collect();
        let all = looks(&list);
        // Each client lists its own computer first.
        for n in 1..list.len() {
            let mut theirs = list.clone();
            theirs.rotate_left(n);
            let mut seen = looks(&theirs);
            seen.rotate_right(n);
            assert_eq!(seen, all);
        }
        let mut icons: Vec<_> = all.iter().map(|l| l.icon).collect();
        icons.sort_unstable();
        icons.dedup();
        assert_eq!(icons.len(), ICONS.len());
        let few = looks(&list[..PLAIN]);
        assert!(few.iter().all(|l| ICONS[..PLAIN].contains(&l.icon)));
        // More computers than icons still have one.
        let many: Vec<_> = list.iter().chain(&list).copied().collect();
        assert_eq!(looks(&many).len(), many.len());
        // Pinned: another hash would change what the user knows a computer by.
        let one = |seed: &str| looks(&[(&none, seed)])[0];
        assert_eq!(one("AB"), one("ab"));
        assert_eq!(hash("a"), 0xe40c_292c);
    }

    #[test]
    fn a_choice_holds_and_an_unknown_one_is_the_default() {
        let none = ComputerLook::default();
        let plain = looks(&[(&none, "x")])[0];
        // The first one gives way to what the second one was given.
        let (taken, red) = (chosen(plain.icon, ""), chosen("", "red"));
        let both = looks(&[(&none, "x"), (&taken, "y")]);
        assert_eq!(both[1].icon, plain.icon);
        assert_ne!(both[0].icon, plain.icon);
        // Two may have the same colour, but not the same icon.
        let both = looks(&[(&red, "x"), (&red, "x")]);
        assert_eq!((both[0].colour, both[1].colour), ("red", "red"));
        assert_ne!(both[0].icon, both[1].icon);
        let same = looks(&[(&taken, "x"), (&taken, "x")]);
        assert_eq!(same[0].icon, plain.icon);
        assert_ne!(same[1].icon, plain.icon);
        assert_eq!(looks(&[(&chosen("sundial", "puce"), "x")])[0], plain);
    }
}
