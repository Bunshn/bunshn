//! Pure layout rules: how wide the right dock may be, when the sidebar gives way, when the
//! composer footer collapses, and what the sidebar's second line keeps when it is tight.

use crate::settings::ChatWidth;
use crate::theme::layout::CHAT_MAX;

/// The chat column never gets narrower than this (px).
pub const MIN_CHAT: f32 = 480.;
/// Below this chat width the composer's selects become icon-only buttons.
pub const COMPACT_BELOW: f32 = 560.;
/// A group of tools beside another needs at least this.
pub const GROUP_MIN: f32 = 240.;

/// A right dock (diff or details) and the range it may be dragged in.
#[derive(Clone, Copy)]
pub struct Dock {
    pub min: f32,
    pub max: f32,
}

/// What the window can afford.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plan {
    /// The sidebar is shown (it is open and was not auto-collapsed).
    pub sidebar: bool,
    /// Widest the dock may be right now.
    pub dock_max: f32,
    /// There is no room for the chat and the dock: only one of them shows.
    pub narrow: bool,
}

impl Plan {
    /// How wide `dock` is, of the width that the user gave it.
    pub fn dock_w(&self, dock: Dock, wanted: f32) -> f32 {
        wanted.min(self.dock_max).max(dock.min.min(self.dock_max))
    }
}

/// The chat and a dock of at least `dock_min` do not fit beside each other.
pub fn narrow(window_w: f32, dock_min: f32) -> bool {
    window_w - MIN_CHAT < dock_min
}

/// Tools below the chat are never lower than this.
pub const BELOW_MIN: f32 = 120.;
/// What the chat keeps above them: its title, some of its text and the message box.
const ABOVE_MIN: f32 = 360.;

/// How high the tools below the chat may be.
pub fn below_max(window_h: f32) -> f32 {
    (window_h * 0.6).min(window_h - ABOVE_MIN).max(BELOW_MIN)
}

/// How high they are, of the height that the user gave them.
pub fn below_height(wanted: f32, window_h: f32) -> f32 {
    wanted.clamp(BELOW_MIN, below_max(window_h))
}

/// Keep `MIN_CHAT` for the chat column: the dock shrinks first (down to its own minimum), then
/// the sidebar auto-collapses; after that, the chat and the dock show one at a time.
pub fn plan(window_w: f32, sidebar_w: f32, sidebar_open: bool, dock: Option<Dock>) -> Plan {
    let Some(d) = dock else {
        return Plan {
            sidebar: sidebar_open,
            dock_max: 0.,
            narrow: false,
        };
    };
    if narrow(window_w, d.min) {
        return Plan {
            sidebar: sidebar_open && window_w - sidebar_w >= MIN_CHAT,
            dock_max: 0.,
            narrow: true,
        };
    }
    let with_sidebar = window_w - sidebar_w - MIN_CHAT;
    let sidebar = sidebar_open && with_sidebar >= d.min;
    let room = if sidebar {
        with_sidebar
    } else {
        window_w - MIN_CHAT
    };
    Plan {
        sidebar,
        dock_max: room.min(d.max),
        narrow: false,
    }
}

/// The side panel in the chat's margin, with the space around its cards.
const SIDE_MIN: f32 = 287.;
const SIDE_MAX: f32 = 364.;

/// The side panel beside the chat's text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Beside {
    pub panel: f32,
    /// Kept free right of the text, which is centred in what is left.
    pub shift: f32,
}

/// Where the side panel stands in a chat of `chat_w`. None: it is a tool.
pub fn side_beside(chat_w: f32, width: ChatWidth) -> Option<Beside> {
    let max = width.max();
    match width {
        ChatWidth::Full => None,
        // The text takes what the panel leaves; the panel grows once the text has its usual width.
        ChatWidth::Session => (chat_w - SIDE_MIN >= MIN_CHAT).then(|| {
            let panel = (chat_w - CHAT_MAX).clamp(SIDE_MIN, SIDE_MAX);
            Beside {
                panel,
                shift: panel,
            }
        }),
        // The text keeps its width, and stays centred while the margin holds the panel.
        ChatWidth::Fixed | ChatWidth::Wider => (chat_w - max >= SIDE_MIN).then(|| {
            let margin = (chat_w - max) / 2.;
            let panel = margin.clamp(SIDE_MIN, SIDE_MAX);
            Beside {
                panel,
                shift: 2. * (panel - margin).max(0.),
            }
        }),
    }
}

/// Width of the chat column given what is shown beside it (the chat itself caps at `chat_max`).
pub fn chat_width(window_w: f32, sidebar: f32, dock: f32, chat_max: f32) -> f32 {
    (window_w - sidebar - dock).min(chat_max)
}

/// Whether the composer footer shows icon-only buttons.
pub fn composer_compact(chat_w: f32) -> bool {
    chat_w < COMPACT_BELOW
}

/// Rough glyph width of the 11px sidebar text.
const CH: f32 = 5.8;

/// Estimated width of `chars` characters of 11px UI text.
pub fn text_px(chars: usize) -> f32 {
    chars as f32 * CH
}
const ICON: f32 = 11.;
const GAP: f32 = 5.;

/// Whether the sidebar's second line has room for the "#N" next to the PR icon: it goes before the
/// branch is cut much. `room` is what the line has for the branch and the pull request.
pub fn pr_number_fits(room: f32, branch_chars: usize, pr_chars: usize) -> bool {
    let badge = ICON + 2. + text_px(pr_chars);
    // Branch icon + gap, then the branch text, then a gap and the badge.
    let left = room - ICON - GAP - badge - GAP;
    text_px(branch_chars) <= left || left >= 60.
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: Dock = Dock {
        min: 380.,
        max: 960.,
    };

    #[core::prelude::v1::test]
    fn the_side_panel_stands_beside_the_text_where_both_fit() {
        use ChatWidth::{Fixed, Full, Session, Wider};
        let at = |w, c| side_beside(w, c).map(|b| (b.panel, b.shift));
        for (chat_w, width, want) in [
            // Set width and panel just do not fit, then just do: the text is at the left.
            (1022., Fixed, None),
            (1023., Fixed, Some((287., 287.))),
            (1326., Wider, None),
            (1327., Wider, Some((287., 287.))),
            // Moved only as far as the panel needs.
            (1209., Fixed, Some((287., 101.))),
            // Centred from where the margin holds the panel.
            (1309., Fixed, Some((287., 1.))),
            (1310., Fixed, Some((287., 0.))),
            (1614., Wider, Some((287., 0.))),
            (1500., Fixed, Some((364., 0.))),
            (2400., Fixed, Some((364., 0.))),
            // The text takes the rest, down to the chat's smallest width.
            (766., Session, None),
            (767., Session, Some((287., 287.))),
            (1023., Session, Some((287., 287.))),
            (1024., Session, Some((288., 288.))),
            (1101., Session, Some((364., 364.))),
            (2400., Session, Some((364., 364.))),
            (2400., Full, None),
        ] {
            assert_eq!(at(chat_w, width), want, "{chat_w} {width:?}");
        }
    }

    #[core::prelude::v1::test]
    fn dock_shrinks_before_the_sidebar_collapses() {
        // Wide window: the dock may grow to its own maximum.
        assert_eq!(
            plan(2000., 256., true, Some(DIFF)),
            Plan {
                sidebar: true,
                dock_max: 960.,
                narrow: false,
            }
        );
        // 1440: 1440 - 256 - 480 = 704 left for the dock; the sidebar stays.
        assert_eq!(
            plan(1440., 256., true, Some(DIFF)),
            Plan {
                sidebar: true,
                dock_max: 704.,
                narrow: false,
            }
        );
        // 1100: 364 < 380 minimum, so the sidebar goes and the dock gets 620.
        assert_eq!(
            plan(1100., 256., true, Some(DIFF)),
            Plan {
                sidebar: false,
                dock_max: 620.,
                narrow: false,
            }
        );
    }

    #[core::prelude::v1::test]
    fn a_narrow_window_folds_the_sidebar_first_and_then_shows_one_of_the_two() {
        let p = |w| plan(w, 256., true, Some(DIFF));
        assert_eq!((p(870.).sidebar, p(870.).narrow), (false, false));
        assert_eq!((p(850.).sidebar, p(850.).narrow), (true, true));
        assert_eq!((p(700.).sidebar, p(700.).narrow), (false, true));
        // Without tools the sidebar is the user's.
        let p = plan(600., 256., true, None);
        assert!(p.sidebar);
        // A hand-collapsed sidebar stays collapsed.
        assert!(!plan(1440., 256., false, Some(DIFF)).sidebar);
    }

    #[core::prelude::v1::test]
    fn tools_below_leave_the_chat_room_to_be_read() {
        assert_eq!(below_max(1000.), 600.);
        assert_eq!(below_max(600.), 240.);
        assert_eq!(below_max(400.), BELOW_MIN);
    }

    #[core::prelude::v1::test]
    fn chat_column_is_at_least_min_when_there_is_room() {
        for w in [900., 1000., 1200., 1440., 1920.] {
            let p = plan(w, 256., true, Some(DIFF));
            let side = if p.sidebar { 256. } else { 0. };
            let dock = p.dock_max.min(640.);
            assert!(chat_width(w, side, dock, 736.) >= MIN_CHAT - 0.01, "{w}");
        }
    }

    #[core::prelude::v1::test]
    fn composer_collapses_below_the_threshold() {
        assert!(composer_compact(559.));
        assert!(!composer_compact(560.));
        assert!(!composer_compact(736.));
    }

    #[core::prelude::v1::test]
    fn the_pr_number_goes_before_the_branch_is_cut_short() {
        assert!(pr_number_fits(220., 12, 4));
        // The branch is cut, but much of it stays.
        assert!(pr_number_fits(160., 40, 4));
        assert!(!pr_number_fits(100., 12, 4));
        assert!(pr_number_fits(100., 3, 4));
    }
}
