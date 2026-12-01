//! Catppuccin Latte (light) and Mocha (dark): the design roles of `docs/design/tokens.js`,
//! mapped onto gpui-kit's theme slots, plus fonts and the type scale.
//!
//! Components read gpui-kit's `cx.theme()`. Tern's own widgets that need a role gpui-kit has no
//! slot for (card, message-surface, code-bg, `*-fg`, terminal-cursor) call [`palette`].

use std::{
    borrow::Cow,
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
};

use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode, theme::ThemeConfig};
use gpui_kit::*;
use serde_json::{Value, json};

use crate::settings::ThemeChoice;

pub const SANS: &str = "Inter";
pub const MONO: &str = "JetBrains Mono";

/// Type scale (px): 2xs, xs, sm, base, lg, xl.
#[allow(dead_code)]
pub mod size {
    pub const XS2: f32 = 11.;
    pub const XS: f32 = 12.;
    pub const SM: f32 = 14.;
    pub const BASE: f32 = 16.;
    /// Sidebar rows and labels use 13 in the design.
    pub const ROW: f32 = 13.;
}

/// Layout scale (px).
pub mod layout {
    pub const SIDEBAR: f32 = 256.;
    pub const TOPBAR: f32 = 52.;
    pub const DETAILS: f32 = 280.;
    pub const DIFF: f32 = 640.;
    pub const CHAT_MAX: f32 = 736.;
    pub const STATUSBAR: f32 = 24.;
}

/// Every role of `tokens.js`.
#[allow(dead_code)]
#[derive(Clone, Copy)]
pub struct Palette {
    pub background: Hsla,
    pub foreground: Hsla,
    pub card: Hsla,
    pub popover: Hsla,
    pub primary: Hsla,
    pub primary_fg: Hsla,
    pub muted: Hsla,
    pub muted_fg: Hsla,
    pub accent: Hsla,
    pub border: Hsla,
    pub input: Hsla,
    pub sidebar: Hsla,
    pub message_surface: Hsla,
    pub code_bg: Hsla,
    pub error: Hsla,
    pub error_fg: Hsla,
    pub success: Hsla,
    pub success_fg: Hsla,
    pub warning: Hsla,
    pub warning_fg: Hsla,
    pub info: Hsla,
    pub info_fg: Hsla,
    pub terminal_cursor: Hsla,
}

/// Hex values in `tokens.js` order, as `(role, hex)`; one source for the palette and the theme JSON.
type Roles = [(&'static str, u32); 23];

const LATTE: Roles = [
    ("background", 0xEFF1F5),
    ("foreground", 0x4C4F69),
    ("card", 0xE6E9EF),
    ("popover", 0xE6E9EF),
    ("primary", 0x1E66F5),
    ("primary-fg", 0xEFF1F5),
    ("muted", 0xE6E9EF),
    ("muted-fg", 0x6C6F85),
    ("accent", 0xCCD0DA),
    ("border", 0xCCD0DA),
    ("input", 0xBCC0CC),
    ("sidebar", 0xE6E9EF),
    ("message-surface", 0xCCD0DA),
    ("code-bg", 0xDCE0E8),
    ("error", 0xD20F39),
    ("error-fg", 0xD20F39),
    ("success", 0x40A02B),
    ("success-fg", 0x40A02B),
    ("warning", 0xDF8E1D),
    ("warning-fg", 0xFE640B),
    ("info", 0x209FB5),
    ("info-fg", 0x1E66F5),
    ("terminal-cursor", 0xDC8A78),
];

const MOCHA: Roles = [
    ("background", 0x1E1E2E),
    ("foreground", 0xCDD6F4),
    ("card", 0x181825),
    ("popover", 0x181825),
    ("primary", 0x89B4FA),
    ("primary-fg", 0x11111B),
    ("muted", 0x181825),
    ("muted-fg", 0xA6ADC8),
    ("accent", 0x313244),
    ("border", 0x313244),
    ("input", 0x45475A),
    ("sidebar", 0x181825),
    ("message-surface", 0x313244),
    ("code-bg", 0x11111B),
    ("error", 0xF38BA8),
    ("error-fg", 0xF38BA8),
    ("success", 0xA6E3A1),
    ("success-fg", 0xA6E3A1),
    ("warning", 0xF9E2AF),
    ("warning-fg", 0xFAB387),
    ("info", 0x74C7EC),
    ("info-fg", 0x89B4FA),
    ("terminal-cursor", 0xF5E0DC),
];

fn palette_of(r: &Roles) -> Palette {
    let c = |i: usize| -> Hsla { rgb(r[i].1).into() };
    Palette {
        background: c(0),
        foreground: c(1),
        card: c(2),
        popover: c(3),
        primary: c(4),
        primary_fg: c(5),
        muted: c(6),
        muted_fg: c(7),
        accent: c(8),
        border: c(9),
        input: c(10),
        sidebar: c(11),
        message_surface: c(12),
        code_bg: c(13),
        error: c(14),
        error_fg: c(15),
        success: c(16),
        success_fg: c(17),
        warning: c(18),
        warning_fg: c(19),
        info: c(20),
        info_fg: c(21),
        terminal_cursor: c(22),
    }
}

static REDUCE_MOTION: AtomicBool = AtomicBool::new(false);

/// Stop the spinner and the streaming text fade (Settings, Appearance).
pub fn set_reduce_motion(on: bool) {
    REDUCE_MOTION.store(on, Ordering::Relaxed);
}

pub fn reduce_motion() -> bool {
    REDUCE_MOTION.load(Ordering::Relaxed)
}

/// `(latte, mocha)` roles, for theme previews.
pub fn palettes() -> (Palette, Palette) {
    (palette_of(&LATTE), palette_of(&MOCHA))
}

/// The active theme's design roles.
pub fn palette(cx: &App) -> Palette {
    palette_of(if cx.theme().is_dark() { &MOCHA } else { &LATTE })
}

fn hex(roles: &Roles, name: &str) -> String {
    let v = roles
        .iter()
        .find(|(n, _)| *n == name)
        .map_or(0, |(_, v)| *v);
    format!("#{v:06X}")
}

/// gpui-kit theme config for one palette. Where the design has no role for a gpui-kit slot, the
/// nearest one is used. `warning` takes the design's `warning-fg` (peach), the colour of "needs you".
fn config(name: &str, dark: bool, r: &Roles) -> ThemeConfig {
    let h = |n: &str| hex(r, n);
    let a = |n: &str, alpha: u8| format!("{}{alpha:02X}", hex(r, n));
    let pairs: Vec<(&str, String)> = vec![
        ("background", h("background").to_string()),
        ("foreground", h("foreground").to_string()),
        ("border", h("border").to_string()),
        ("input.border", h("input").to_string()),
        ("ring", h("primary").to_string()),
        ("caret", h("terminal-cursor").to_string()),
        ("selection.background", a("primary", 0x55).to_string()),
        ("link", h("primary").to_string()),
        ("link.hover", h("primary").to_string()),
        ("link.active", h("primary").to_string()),
        ("overlay", "#00000066".to_string()),
        ("primary.background", h("primary").to_string()),
        ("primary.foreground", h("primary-fg").to_string()),
        ("secondary.background", h("accent").to_string()),
        ("secondary.foreground", h("foreground").to_string()),
        ("secondary.hover.background", h("input").to_string()),
        ("secondary.active.background", h("input").to_string()),
        ("muted.background", h("muted").to_string()),
        ("muted.foreground", h("muted-fg").to_string()),
        ("accent.background", h("accent").to_string()),
        ("accent.foreground", h("foreground").to_string()),
        ("popover.background", h("popover").to_string()),
        ("popover.foreground", h("foreground").to_string()),
        ("sidebar.background", h("sidebar").to_string()),
        ("sidebar.foreground", h("foreground").to_string()),
        ("sidebar.border", h("border").to_string()),
        ("sidebar.accent.background", h("accent").to_string()),
        ("sidebar.accent.foreground", h("foreground").to_string()),
        ("sidebar.primary.background", h("primary").to_string()),
        ("sidebar.primary.foreground", h("primary-fg").to_string()),
        ("danger.background", h("error").to_string()),
        ("danger.foreground", h("primary-fg").to_string()),
        ("success.background", h("success").to_string()),
        ("success.foreground", h("primary-fg").to_string()),
        ("warning.background", h("warning-fg").to_string()),
        ("warning.foreground", h("primary-fg").to_string()),
        ("info.background", h("info").to_string()),
        ("info.foreground", h("primary-fg").to_string()),
        ("accordion.background", h("background").to_string()),
        ("group_box.background", h("card").to_string()),
        ("group_box.foreground", h("foreground").to_string()),
        ("list.background", h("background").to_string()),
        ("list.active.background", a("accent", 0xCC).to_string()),
        ("list.active.border", h("primary").to_string()),
        ("list.hover.background", a("accent", 0x80).to_string()),
        ("list.head.background", h("card").to_string()),
        ("list.even.background", h("background").to_string()),
        ("table.background", h("background").to_string()),
        ("table.head.background", h("card").to_string()),
        ("table.hover.background", a("accent", 0x80).to_string()),
        ("table.active.background", h("accent").to_string()),
        ("table.row.border", h("border").to_string()),
        ("tab.background", "#00000000".to_string()),
        ("tab.foreground", h("muted-fg").to_string()),
        ("tab.active.background", h("accent").to_string()),
        ("tab.active.foreground", h("foreground").to_string()),
        ("tab_bar.background", h("card").to_string()),
        ("title_bar.background", h("sidebar").to_string()),
        ("title_bar.border", h("border").to_string()),
        ("status_bar.background", h("sidebar").to_string()),
        ("status_bar.border", h("border").to_string()),
        ("scrollbar.background", "#00000000".to_string()),
        ("scrollbar.thumb.background", h("input").to_string()),
        (
            "scrollbar.thumb.hover.background",
            h("muted-fg").to_string(),
        ),
        ("switch.background", h("input").to_string()),
        ("switch.thumb.background", h("background").to_string()),
        ("slider.background", h("input").to_string()),
        ("slider.thumb.background", h("primary").to_string()),
        ("progress.bar.background", h("primary").to_string()),
        ("skeleton.background", h("accent").to_string()),
        ("window.border", h("border").to_string()),
        ("drag.border", h("primary").to_string()),
        ("drop_target.background", a("primary", 0x33).to_string()),
        ("button.background", h("accent").to_string()),
        ("button.foreground", h("foreground").to_string()),
        ("button.hover.background", h("input").to_string()),
        ("button.active.background", h("input").to_string()),
    ];
    let mut colors: serde_json::Map<String, Value> = pairs
        .into_iter()
        .map(|(k, v)| (k.to_owned(), json!(v)))
        .collect();
    colors.insert("base.blue".into(), json!(h("primary")));
    colors.insert("base.green".into(), json!(h("success")));
    colors.insert("base.red".into(), json!(h("error")));
    colors.insert("base.yellow".into(), json!(h("warning")));
    colors.insert("base.cyan".into(), json!(h("info")));
    serde_json::from_value(json!({
        "name": name,
        "mode": if dark { "dark" } else { "light" },
        "font.size": size::SM,
        "font.family": SANS,
        "mono_font.family": MONO,
        "mono_font.size": 13.,
        "radius": 6,
        "radius.lg": 8,
        "shadow": false,
        "colors": colors,
    }))
    .expect("valid theme config")
}

const FONTS: [&[u8]; 6] = [
    include_bytes!("../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-SemiBold.ttf"),
];

/// Register the bundled fonts and the two themes, then apply `choice`. Call after `init`.
pub fn install(choice: ThemeChoice, cx: &mut App) {
    if let Err(e) = cx
        .text_system()
        .add_fonts(FONTS.iter().map(|f| Cow::Borrowed(*f)).collect())
    {
        eprintln!("font registration failed: {e:#}");
    }
    let (latte, mocha) = (
        Rc::new(config("Catppuccin Latte", false, &LATTE)),
        Rc::new(config("Catppuccin Mocha", true, &MOCHA)),
    );
    {
        let t = Theme::global_mut(cx);
        t.light_theme = latte;
        t.dark_theme = mocha;
    }
    apply(choice, cx);
}

/// Switch to `choice`; `System` follows the OS light/dark setting.
pub fn apply(choice: ThemeChoice, cx: &mut App) {
    let mode = match choice {
        ThemeChoice::Mocha => ThemeMode::Dark,
        ThemeChoice::Latte => ThemeMode::Light,
        ThemeChoice::System => cx.window_appearance().into(),
    };
    Theme::change(mode, None, cx);
}
