//! Groups with tabs, beside and above each other: pure rules on a tree of splits and tab groups.
//! The tools (`place.rs`) and the panels of the sub-threads (`panes.rs`) both stand in one, and
//! `board.rs` draws it and tells what the user did to it.

use serde::{Deserialize, Serialize};

/// The least size of a panel.
pub const LEAST: (f32, f32) = (360., 280.);
/// Rounding of the dock's sizes is no reason to say that a panel is too small.
const SLACK: f32 = 1.;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Node<K> {
    /// Side by side (`across`), or one above the other; each part with the size the user gave it.
    Split {
        across: bool,
        parts: Vec<(Option<f32>, Node<K>)>,
    },
    /// Panels in one place, `front` of them in sight.
    Tabs { panes: Vec<K>, front: usize },
}

impl<K: Clone + PartialEq> Node<K> {
    pub fn one(pane: K) -> Self {
        Self::Tabs {
            panes: vec![pane],
            front: 0,
        }
    }

    fn split(across: bool, mut parts: Vec<Node<K>>) -> Self {
        match parts.len() {
            1 => parts.remove(0),
            _ => Self::Split {
                across,
                parts: parts.into_iter().map(|p| (None, p)).collect(),
            },
        }
    }

    /// No group and no split is empty, as a file written by hand may have it.
    pub fn sound(&self) -> bool {
        match self {
            Self::Tabs { panes, .. } => !panes.is_empty(),
            Self::Split { parts, .. } => !parts.is_empty() && parts.iter().all(|(_, p)| p.sound()),
        }
    }

    /// The groups, in reading order.
    pub fn groups(&self) -> Vec<(&[K], usize)> {
        match self {
            Self::Tabs { panes, front } => vec![(panes, (*front).min(panes.len() - 1))],
            Self::Split { parts, .. } => parts.iter().flat_map(|(_, p)| p.groups()).collect(),
        }
    }

    pub fn panes(&self) -> Vec<K> {
        let all = self.groups().into_iter();
        all.flat_map(|(panes, _)| panes.iter().cloned()).collect()
    }

    /// The same tree of other names.
    pub fn map<T: Clone + PartialEq>(&self, name: &dyn Fn(&K) -> T) -> Node<T> {
        match self {
            Self::Tabs { panes, front } => Node::Tabs {
                panes: panes.iter().map(name).collect(),
                front: *front,
            },
            Self::Split { across, parts } => Node::Split {
                across: *across,
                parts: parts.iter().map(|(s, p)| (*s, p.map(name))).collect(),
            },
        }
    }

    /// Without `pane`, and without what that leaves empty.
    pub fn without(&self, pane: &K) -> Option<Self> {
        self.keep(&|p| p != pane)
    }

    /// `pane` is the one its group shows.
    pub fn bring(&mut self, pane: &K) {
        match self {
            Self::Tabs { panes, front } => {
                if let Some(ix) = panes.iter().position(|p| p == pane) {
                    *front = ix;
                }
            }
            Self::Split { parts, .. } => parts.iter_mut().for_each(|(_, p)| p.bring(pane)),
        }
    }

    /// The group of `pane`, and which of it is in front.
    pub fn group(&self, pane: &K) -> Option<(&[K], usize)> {
        self.groups().into_iter().find(|(p, _)| p.contains(pane))
    }

    /// The group at the top right.
    pub fn corner(&self) -> &[K] {
        match self {
            Self::Tabs { panes, .. } => panes,
            Self::Split { across, parts } => {
                let part = if *across { parts.last() } else { parts.first() };
                part.expect("a part").1.corner()
            }
        }
    }

    /// The groups that no other stands above.
    pub fn top(&self) -> Vec<&[K]> {
        match self {
            Self::Tabs { panes, .. } => vec![panes],
            Self::Split {
                across: true,
                parts,
            } => parts.iter().flat_map(|(_, p)| p.top()).collect(),
            Self::Split { parts, .. } => parts.first().expect("a part").1.top(),
        }
    }

    /// How many groups stand beside each other at most.
    pub fn columns(&self) -> usize {
        let Self::Split { across, parts } = self else {
            return 1;
        };
        let all = parts.iter().map(|(_, p)| p.columns());
        if *across {
            all.sum()
        } else {
            all.max().unwrap_or(1)
        }
    }

    /// Take the sizes that `drawn` has: the same tree, or one without the panels that are hidden.
    pub fn take_sizes(&mut self, drawn: &Self) {
        let (Self::Split { parts, .. }, Self::Split { parts: new, .. }) = (self, drawn) else {
            return;
        };
        for (size, part) in parts {
            let its = part.panes();
            let same = |p: &Self| p.panes().iter().any(|k| its.contains(k));
            if let Some((s, p)) = new.iter().find(|(_, p)| same(p)) {
                *size = *s;
                part.take_sizes(p);
            }
        }
    }

    /// Only the panels that `keeps` says.
    pub fn keep(&self, keeps: &dyn Fn(&K) -> bool) -> Option<Self> {
        match self {
            Self::Tabs { panes, front } => {
                let shown = panes.get(*front);
                let panes: Vec<K> = panes.iter().filter(|p| keeps(p)).cloned().collect();
                let front = shown.and_then(|s| panes.iter().position(|p| p == s));
                (!panes.is_empty()).then(|| Self::Tabs {
                    panes,
                    front: front.unwrap_or(0),
                })
            }
            Self::Split { across, parts } => {
                let mut left: Vec<_> = parts
                    .iter()
                    .filter_map(|(size, p)| Some((*size, p.keep(keeps)?)))
                    .collect();
                match left.len() {
                    0 => None,
                    1 => Some(left.remove(0).1),
                    _ => Some(Self::Split {
                        across: *across,
                        parts: left,
                    }),
                }
            }
        }
    }

    /// The same without which tab is in front.
    pub fn frontless(&self) -> Self {
        match self {
            Self::Tabs { panes, .. } => Self::Tabs {
                panes: panes.clone(),
                front: 0,
            },
            Self::Split { across, parts } => Self::Split {
                across: *across,
                parts: parts.iter().map(|(s, p)| (*s, p.frontless())).collect(),
            },
        }
    }

    /// The same without the sizes and which tab is in front: what an arrangement is.
    pub fn shape(&self) -> Self {
        match self {
            Self::Tabs { panes, .. } => Self::Tabs {
                panes: panes.clone(),
                front: 0,
            },
            Self::Split { across, parts } => Self::Split {
                across: *across,
                parts: parts.iter().map(|(_, p)| (None, p.shape())).collect(),
            },
        }
    }

    /// The least room in which every group has `LEAST`.
    pub fn least(&self) -> (f32, f32) {
        match self {
            Self::Tabs { .. } => LEAST,
            Self::Split { across, parts } => {
                let all = parts.iter().map(|(_, p)| p.least());
                all.fold((0., 0.), |(w, h), (pw, ph)| match across {
                    true => (w + pw, f32::max(h, ph)),
                    false => (f32::max(w, pw), h + ph),
                })
            }
        }
    }

    /// The groups with their width and height, in a room of `w` by `h`.
    pub fn rooms(&self, w: f32, h: f32) -> Vec<(&[K], usize, f32, f32)> {
        match self {
            Self::Tabs { panes, front } => vec![(panes, (*front).min(panes.len() - 1), w, h)],
            Self::Split { across, parts } => {
                let sizes: Vec<_> = parts.iter().map(|(s, _)| *s).collect();
                let sizes = shares(if *across { w } else { h }, &sizes);
                let each = parts.iter().zip(sizes);
                each.flat_map(|((_, p), size)| match across {
                    true => p.rooms(size, h),
                    false => p.rooms(w, size),
                })
                .collect()
            }
        }
    }

    pub fn fits(&self, w: f32, h: f32) -> bool {
        let mut rooms = self.rooms(w, h).into_iter();
        rooms.all(|(.., w, h)| w + SLACK >= LEAST.0 && h + SLACK >= LEAST.1)
    }

    /// The sizes the user dragged to, pushed back to the least where a part is under it. `None`
    /// when nothing had to change.
    pub fn clamped(&self, w: f32, h: f32) -> Option<Self> {
        let Self::Split { across, parts } = self else {
            return None;
        };
        let total = if *across { w } else { h };
        let sizes: Vec<_> = parts.iter().map(|(s, _)| *s).collect();
        let now = shares(total, &sizes);
        let mins: Vec<_> = parts
            .iter()
            .map(|(_, p)| if *across { p.least().0 } else { p.least().1 })
            .collect();
        let new = clamp(total, &now, &mins);
        let mut changed = new.iter().zip(&now).any(|(a, b)| (a - b).abs() > SLACK);
        let parts = parts
            .iter()
            .zip(&new)
            .map(|((_, p), size)| {
                let (w, h) = if *across { (*size, h) } else { (w, *size) };
                let inner = p.clamped(w, h);
                changed |= inner.is_some();
                (*size, inner.unwrap_or_else(|| p.clone()))
            })
            .collect::<Vec<_>>();
        changed.then(|| Self::Split {
            across: *across,
            parts: parts.into_iter().map(|(s, p)| (Some(s), p)).collect(),
        })
    }

    /// A drag split a group where there is no room for two: the panel that moved, and the one it
    /// split off from, whose group it joins instead. `was` is the tree before the drag.
    pub fn crowded(&self, was: &Self, w: f32, h: f32) -> Option<(K, K)> {
        if self.fits(w, h) {
            return None;
        }
        // The moved panel is one that, taken out of both trees, leaves them alike.
        let alone = self.groups().into_iter().filter(|(p, _)| p.len() == 1);
        let alone: Vec<K> = alone.map(|(p, _)| p[0].clone()).collect();
        // Of two that would do, the later one: it was put beside the other.
        let moved = alone.into_iter().rev().find(|p| {
            let (old, new) = (was.without(p), self.without(p));
            old.map(|n| n.shape()) == new.map(|n| n.shape())
        })?;
        let beside = self.beside(&moved)?;
        Some((moved, beside))
    }

    /// A panel of the part next to the group of `pane`, in the split that holds that group.
    fn beside(&self, pane: &K) -> Option<K> {
        let Self::Split { parts, .. } = self else {
            return None;
        };
        let own = |n: &Self| matches!(n, Self::Tabs { panes, .. } if panes.contains(pane));
        match parts.iter().position(|(_, p)| own(p)) {
            Some(ix) => {
                let next = if ix == 0 { 1 } else { ix - 1 };
                parts.get(next)?.1.panes().first().cloned()
            }
            None => parts.iter().find_map(|(_, p)| p.beside(pane)),
        }
    }

    /// `pane` as a tab of the group that holds `with`; it comes to the front only if `front`.
    pub fn join(&mut self, with: &K, pane: K, front: bool) -> bool {
        match self {
            Self::Tabs { panes, front: at } => {
                let here = panes.contains(with);
                if here {
                    panes.push(pane);
                    if front {
                        *at = panes.len() - 1;
                    }
                }
                here
            }
            Self::Split { parts, .. } => parts
                .iter_mut()
                .any(|(_, p)| p.join(with, pane.clone(), front)),
        }
    }

    /// The group that holds `with` shares its room with a new one, right of it or below it; with
    /// `first`, left of it or above it.
    pub fn halve(&mut self, with: &K, across: bool, first: bool, pane: &K) -> bool {
        match self {
            Self::Tabs { panes, .. } => {
                let here = panes.contains(with);
                if here {
                    let mut parts = vec![self.clone(), Self::one(pane.clone())];
                    if first {
                        parts.reverse();
                    }
                    *self = Self::split(across, parts);
                }
                here
            }
            Self::Split {
                across: its, parts, ..
            } => {
                let own = |n: &Self| matches!(n, Self::Tabs { panes, .. } if panes.contains(with));
                match parts.iter().position(|(_, p)| own(p)) {
                    // Along the split it is in, the new one is its neighbour there.
                    Some(ix) if *its == across => {
                        let half = parts[ix].0.map(|s| s / 2.);
                        parts[ix].0 = half;
                        let at = if first { ix } else { ix + 1 };
                        parts.insert(at, (half, Self::one(pane.clone())));
                        true
                    }
                    _ => (parts.iter_mut()).any(|(_, p)| p.halve(with, across, first, pane)),
                }
            }
        }
    }

    /// Put a new panel into an arrangement the user made, which is otherwise left alone: the
    /// largest group is halved along its longer side if both halves keep the least size, else
    /// along the other, else the panel is a tab. `over`: the thread of a panel is over.
    pub fn place(&mut self, pane: K, w: f32, h: f32, over: &dyn Fn(&K) -> bool) {
        let rooms = self.rooms(w, h);
        let mut largest = &rooms[0];
        for room in &rooms {
            if room.2 * room.3 > largest.2 * largest.3 {
                largest = room;
            }
        }
        let (panes, front, w, h) = *largest;
        let with = panes[front].clone();
        let across = w / 2. + SLACK >= LEAST.0 && h + SLACK >= LEAST.1;
        let down = h / 2. + SLACK >= LEAST.1 && w + SLACK >= LEAST.0;
        let side = match (across, down) {
            (true, true) => Some(w >= h),
            (true, false) => Some(true),
            (false, true) => Some(false),
            (false, false) => None,
        };
        match side {
            Some(across) => {
                self.halve(&with, across, false, &pane);
            }
            None => {
                let with = tab_group(&self.groups(), over);
                self.join(&with, pane, false);
            }
        }
    }
}

/// A panel of the group that takes a further tab: one whose front thread is over, else the one
/// with the fewest tabs, the first of equals.
fn tab_group<K: Clone>(groups: &[(&[K], usize)], over: &dyn Fn(&K) -> bool) -> K {
    let done = groups.iter().find(|(p, front)| over(&p[*front]));
    let fewest = || groups.iter().min_by_key(|(p, _)| p.len());
    let (panes, front) = done.or_else(fewest).expect("a group");
    panes[*front].clone()
}

/// The even grid of `panes`, in the order they opened, in a room of `w` by `h`: rows, then tabs
/// when it is full. `None` for no panels.
pub fn grid<K: Clone + PartialEq>(
    panes: &[K],
    w: f32,
    h: f32,
    over: &dyn Fn(&K) -> bool,
) -> Option<Node<K>> {
    if panes.is_empty() {
        return None;
    }
    let columns = ((w / LEAST.0) as usize).max(1);
    let rows = ((h / LEAST.1) as usize).max(1);
    let n = panes.len();
    let root = (n as f32).sqrt().ceil() as usize;
    // As near square as it gets, and wider where the rows run out.
    let columns = columns.min(root.max(n.div_ceil(rows)));
    let cells = n.min(columns.saturating_mul(rows));
    let lines: Vec<_> = panes[..cells]
        .chunks(columns)
        .map(|line| Node::split(true, line.iter().cloned().map(Node::one).collect()))
        .collect();
    let mut tree = Node::split(false, lines);
    for pane in &panes[cells..] {
        let with = tab_group(&tree.groups(), over);
        tree.join(&with, pane.clone(), false);
    }
    Some(tree)
}

/// The pixel sizes of the parts of a split that has `total`: those without one share the rest,
/// and all are scaled to fill it, as the dock does.
fn shares(total: f32, sizes: &[Option<f32>]) -> Vec<f32> {
    let given: f32 = sizes.iter().flatten().sum();
    let free = sizes.iter().filter(|s| s.is_none()).count();
    let each = match free {
        0 => 0.,
        n if given >= total => total / sizes.len().max(n) as f32,
        n => (total - given) / n as f32,
    };
    let all: Vec<f32> = sizes.iter().map(|s| s.unwrap_or(each)).collect();
    let sum: f32 = all.iter().sum();
    match sum > 0. {
        true => all.iter().map(|s| s * total / sum).collect(),
        false => vec![total / sizes.len() as f32; sizes.len()],
    }
}

/// `sizes` with none under its least, the room taken from those that have more. Unchanged where
/// the least sizes do not fit at all.
fn clamp(total: f32, sizes: &[f32], mins: &[f32]) -> Vec<f32> {
    if mins.iter().sum::<f32>() > total + SLACK {
        return sizes.to_vec();
    }
    let short: f32 = sizes.iter().zip(mins).map(|(s, m)| (m - s).max(0.)).sum();
    let spare: f32 = sizes.iter().zip(mins).map(|(s, m)| (s - m).max(0.)).sum();
    sizes
        .iter()
        .zip(mins)
        .map(|(s, m)| match s > m {
            true => s - (s - m) * short / spare,
            false => *m,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "0 1 / 2" is two beside each other above a third; "0+3" has tabs.
    fn drawn(n: &Node<usize>) -> String {
        match n {
            Node::Tabs { panes, .. } => {
                let names: Vec<_> = panes.iter().map(usize::to_string).collect();
                names.join("+")
            }
            Node::Split { across, parts } => {
                let inner = parts.iter().map(|(_, p)| match p {
                    Node::Split { .. } => format!("({})", drawn(p)),
                    _ => drawn(p),
                });
                let by = if *across { " " } else { " / " };
                inner.collect::<Vec<_>>().join(by)
            }
        }
    }

    fn of(n: usize, w: f32) -> String {
        let all: Vec<usize> = (0..n).collect();
        drawn(&grid(&all, w, 860., &|_| false).unwrap())
    }

    #[core::prelude::v1::test]
    fn the_even_grid_for_1_2_4_and_8_panels() {
        for w in [360., 560.] {
            assert_eq!(of(1, w), "0");
            assert_eq!(of(2, w), "0 / 1");
            assert_eq!(of(4, w), "0+3 / 1 / 2");
            assert_eq!(of(8, w), "0+3+6 / 1+4+7 / 2+5");
        }
        for w in [1100., 1600.] {
            assert_eq!(of(1, w), "0");
            assert_eq!(of(2, w), "0 1");
            assert_eq!(of(4, w), "(0 1) / (2 3)");
        }
        assert_eq!(of(8, 1100.), "(0 1 2) / (3 4 5) / (6 7)");
        assert_eq!(of(8, 1600.), "(0 1 2) / (3 4 5) / (6 7)");
        // From the 10th on there are tabs at 1100 wide.
        assert_eq!(of(10, 1100.), "(0+9 1 2) / (3 4 5) / (6 7 8)");
    }

    #[core::prelude::v1::test]
    fn a_further_tab_goes_to_a_thread_that_is_over() {
        let all: Vec<usize> = (0..4).collect();
        let tree = grid(&all, 360., 860., &|p| *p == 2).unwrap();
        assert_eq!(drawn(&tree), "0 / 1 / 2+3");
    }

    #[core::prelude::v1::test]
    fn a_new_panel_halves_the_largest_group_else_is_a_tab() {
        let mut tree = Node::one(0);
        tree.place(1, 800., 600., &|_| false);
        assert_eq!(drawn(&tree), "0 1");
        // 400 by 600: only one above the other keeps the least size.
        tree.place(2, 800., 600., &|_| false);
        assert_eq!(drawn(&tree), "(0 / 2) 1");
        tree.place(3, 800., 600., &|_| false);
        assert_eq!(drawn(&tree), "(0 / 2) (1 / 3)");
        tree.place(4, 800., 600., &|p| *p == 3);
        assert_eq!(drawn(&tree), "(0 / 2) (1 / 3+4)");
    }

    #[core::prelude::v1::test]
    fn dragged_sizes_keep_the_least() {
        let part = |s, k| (Some(s), Node::one(k));
        let tree = Node::Split {
            across: true,
            parts: vec![part(100., 0), part(700., 1)],
        };
        let new = tree.clamped(800., 600.).unwrap();
        let widths: Vec<_> = new.rooms(800., 600.).iter().map(|r| r.2).collect();
        assert_eq!(widths, [360., 440.]);
        assert_eq!(new.clamped(800., 600.), None);
    }

    #[core::prelude::v1::test]
    fn a_split_without_room_becomes_a_tab() {
        let was = Node::split(false, vec![Node::one(0), Node::one(1)]);
        // 1 was dragged beside 0 in a room 360 wide.
        let now = Node::split(true, vec![Node::one(0), Node::one(1)]);
        assert_eq!(now.crowded(&was, 360., 860.), Some((1, 0)));
        assert_eq!(now.crowded(&was, 800., 860.), None);
        let mut fixed = now.without(&1).unwrap();
        fixed.join(&0, 1, true);
        assert_eq!(drawn(&fixed), "0+1");
    }

    #[core::prelude::v1::test]
    fn a_new_group_stands_on_the_side_asked_for() {
        for (across, first, want) in [
            (true, false, "0+1 9"),
            (true, true, "9 0+1"),
            (false, false, "0+1 / 9"),
            (false, true, "9 / 0+1"),
        ] {
            let mut tree = Node::one(0);
            tree.join(&0, 1, false);
            assert!(tree.halve(&1, across, first, &9));
            assert_eq!(drawn(&tree), want);
        }
        let row = |a, b| Node::split(true, vec![Node::one(a), Node::one(b)]);
        let mut tree = Node::split(false, vec![row(0, 1), Node::one(2)]);
        tree.halve(&1, true, true, &9);
        assert_eq!(drawn(&tree), "(0 9 1) / 2");
        assert_eq!((tree.corner(), tree.columns()), (&[1][..], 3));
        assert_eq!(tree.top(), [&[0][..], &[9], &[1]]);
    }

    #[test]
    fn placing_ends_for_any_size() {
        let sizes = [
            0.,
            1.,
            359.,
            360.,
            721.,
            1e9,
            f32::MAX,
            f32::INFINITY,
            f32::NAN,
        ];
        let never = |_: &i32| false;
        for (w, h) in sizes.iter().flat_map(|w| sizes.map(|h| (*w, h))) {
            for n in 0..10 {
                let panes: Vec<i32> = (0..n).collect();
                let Some(mut tree) = grid(&panes, w, h, &never) else {
                    continue;
                };
                let was = tree.clone();
                tree.place(n, w, h, &never);
                assert_eq!(tree.panes().len(), panes.len() + 1, "{w} x {h}");
                tree.fits(w, h);
                tree.clamped(w, h);
                tree.crowded(&was, w, h);
            }
        }
    }
}
