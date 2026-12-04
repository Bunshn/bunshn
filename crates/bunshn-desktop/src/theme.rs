//! Catppuccin Latte/Mocha and a neutral light/dark pair: the design roles of `docs/design/tokens.js`,
//! mapped onto gpui-kit's theme slots, plus fonts and the type scale.
//!
//! Components read gpui-kit's `cx.theme()`. Bunshn's own widgets that need a role gpui-kit has no
//! slot for (card, message-surface, code-bg, `*-fg`, terminal-cursor) call [`palette`].

use std::{
    borrow::Cow,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering},
    },
};

use gpui_kit::component::{
    ActiveTheme as _, Theme, ThemeMode, highlighter::HighlightTheme, theme::ThemeConfig,
};
use gpui_kit::*;
use serde_json::{Value, json};

use crate::settings::{DiagramFont, PaletteChoice, Settings, ThemeChoice};

pub const SANS: &str = "Inter";
/// The bundled code font, used when no other is chosen.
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
/// Text sizes: every UI text size is one of these (code views and the terminal have their own).
pub mod text {
    /// Section labels, tags, badges, counts.
    pub const XS: f32 = 11.;
    /// Secondary text and metadata.
    pub const SM: f32 = 12.;
    /// Panel, list and menu body.
    pub const MD: f32 = 13.;
    /// Titles and primary rows.
    pub const LG: f32 = 14.;
    /// Headline figures and empty-state or page headings.
    pub const XL: f32 = 18.;
}

/// Icon sizes.
pub mod glyph {
    /// Inline with `text::XS` / `text::SM`.
    pub const SM: f32 = 12.;
    /// Inline with body and title text.
    pub const MD: f32 = 14.;
    /// Empty states.
    pub const XL: f32 = 28.;
}

pub mod layout {
    pub const SIDEBAR: f32 = 256.;
    pub const TOPBAR: f32 = 40.;
    pub const CHAT_MAX: f32 = 736.;
    pub const CHAT_WIDE: f32 = 1040.;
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

/// Neutral light: zinc greys with a blue accent.
const NEUTRAL_LIGHT: Roles = [
    ("background", 0xFFFFFF),
    ("foreground", 0x09090B),
    ("card", 0xFAFAFA),
    ("popover", 0xFFFFFF),
    ("primary", 0x2563EB),
    ("primary-fg", 0xFFFFFF),
    ("muted", 0xF4F4F5),
    ("muted-fg", 0x71717A),
    ("accent", 0xF4F4F5),
    ("border", 0xE4E4E7),
    ("input", 0xD4D4D8),
    ("sidebar", 0xFAFAFA),
    ("message-surface", 0xF4F4F5),
    ("code-bg", 0xF4F4F5),
    ("error", 0xDC2626),
    ("error-fg", 0xDC2626),
    ("success", 0x16A34A),
    ("success-fg", 0x16A34A),
    ("warning", 0xCA8A04),
    ("warning-fg", 0xEA580C),
    ("info", 0x0891B2),
    ("info-fg", 0x2563EB),
    ("terminal-cursor", 0x27272A),
];

/// Neutral dark.
const NEUTRAL_DARK: Roles = [
    ("background", 0x09090B),
    ("foreground", 0xFAFAFA),
    ("card", 0x0F0F12),
    ("popover", 0x111114),
    ("primary", 0x3B82F6),
    ("primary-fg", 0xFAFAFA),
    ("muted", 0x18181B),
    ("muted-fg", 0xA1A1AA),
    ("accent", 0x27272A),
    ("border", 0x27272A),
    ("input", 0x3F3F46),
    ("sidebar", 0x0F0F12),
    ("message-surface", 0x27272A),
    ("code-bg", 0x111114),
    ("error", 0xF87171),
    ("error-fg", 0xF87171),
    ("success", 0x4ADE80),
    ("success-fg", 0x4ADE80),
    ("warning", 0xFACC15),
    ("warning-fg", 0xFB923C),
    ("info", 0x38BDF8),
    ("info-fg", 0x60A5FA),
    ("terminal-cursor", 0xE4E4E7),
];

/// The palette family in use (0 Catppuccin, 1 Neutral).
static FAMILY: AtomicU8 = AtomicU8::new(0);
/// The chosen code font; `None` is the bundled [`MONO`].
static CODE_FONT: Mutex<Option<SharedString>> = Mutex::new(None);
/// The chosen UI font; `None` is the bundled [`SANS`].
static UI_FONT: Mutex<Option<SharedString>> = Mutex::new(None);
/// Diagrams use the code font rather than the UI font.
static DIAGRAM_CODE: AtomicBool = AtomicBool::new(false);
/// Chat code block size in px, as `f32` bits (13).
static CODE_BLOCK_SIZE: AtomicU32 = AtomicU32::new(0x4150_0000);

/// Size of code blocks and inline code in chat.
pub fn code_block_size() -> f32 {
    f32::from_bits(CODE_BLOCK_SIZE.load(Ordering::Relaxed))
}

fn family() -> PaletteChoice {
    match FAMILY.load(Ordering::Relaxed) {
        1 => PaletteChoice::Neutral,
        _ => PaletteChoice::Catppuccin,
    }
}

fn roles(dark: bool) -> &'static Roles {
    match (family(), dark) {
        (PaletteChoice::Catppuccin, false) => &LATTE,
        (PaletteChoice::Catppuccin, true) => &MOCHA,
        (PaletteChoice::Neutral, false) => &NEUTRAL_LIGHT,
        (PaletteChoice::Neutral, true) => &NEUTRAL_DARK,
    }
}

/// The UI font: controls, chat and (by default) diagrams.
pub fn sans() -> SharedString {
    UI_FONT
        .lock()
        .ok()
        .and_then(|f| f.clone())
        .unwrap_or_else(|| SANS.into())
}

/// The font Mermaid and PlantUML diagrams are drawn in.
pub fn diagram_font() -> SharedString {
    if DIAGRAM_CODE.load(Ordering::Relaxed) {
        mono()
    } else {
        sans()
    }
}

/// The code font: terminal, diffs, code blocks, commands.
pub fn mono() -> SharedString {
    CODE_FONT
        .lock()
        .ok()
        .and_then(|f| f.clone())
        .unwrap_or_else(|| MONO.into())
}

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

/// `(light, dark)` roles of the current family, for theme previews.
pub fn palettes() -> (Palette, Palette) {
    (palette_of(roles(false)), palette_of(roles(true)))
}

/// The active theme's design roles.
pub fn palette(cx: &App) -> Palette {
    palette_of(roles(cx.theme().is_dark()))
}

fn hex(roles: &Roles, name: &str) -> String {
    let v = roles
        .iter()
        .find(|(n, _)| *n == name)
        .map_or(0, |(_, v)| *v);
    format!("#{v:06X}")
}

/// Syntax colours in `highlight` order: keyword, string, comment, function, type, number,
/// operator, property, punctuation, escape, title, constructor, variant, variable.
type Syntax = [u32; 14];

/// Syntax themes for Settings > Appearance, as `(name, dark, light)`; each follows the light/dark
/// mode. "Match palette" (an empty setting) picks Catppuccin or GitHub by palette family.
#[rustfmt::skip]
pub const SYNTAX_THEMES: [(&str, Syntax, Syntax); 6] = [
    ("Catppuccin",
     [0xCBA6F7, 0xA6E3A1, 0x9399B2, 0x89B4FA, 0xF9E2AF, 0xFAB387, 0x89DCEB, 0xB4BEFE, 0x9399B2, 0xF5C2E7, 0xF38BA8, 0x74C7EC, 0x94E2D5, 0xCDD6F4],
     [0x8839EF, 0x40A02B, 0x7C7F93, 0x1E66F5, 0xDF8E1D, 0xFE640B, 0x04A5E5, 0x7287FD, 0x7C7F93, 0xEA76CB, 0xD20F39, 0x209FB5, 0x179299, 0x4C4F69]),
    ("GitHub",
     [0xFF7B72, 0xA5D6FF, 0x8B949E, 0xD2A8FF, 0xFFA657, 0x79C0FF, 0xFF7B72, 0x79C0FF, 0x8B949E, 0x79C0FF, 0x79C0FF, 0xFFA657, 0x79C0FF, 0xE6EDF3],
     [0xCF222E, 0x0A3069, 0x6E7781, 0x8250DF, 0x953800, 0x0550AE, 0xCF222E, 0x0550AE, 0x57606A, 0x0550AE, 0x0550AE, 0x953800, 0x0550AE, 0x24292F]),
    ("One",
     [0xC678DD, 0x98C379, 0x7F848E, 0x61AFEF, 0xE5C07B, 0xD19A66, 0x56B6C2, 0xE06C75, 0xABB2BF, 0x56B6C2, 0xE06C75, 0xE5C07B, 0x56B6C2, 0xABB2BF],
     [0xA626A4, 0x50A14F, 0xA0A1A7, 0x4078F2, 0xC18401, 0x986801, 0x0184BC, 0xE45649, 0x383A42, 0x0184BC, 0xE45649, 0xC18401, 0x0184BC, 0x383A42]),
    ("Gruvbox",
     [0xFB4934, 0xB8BB26, 0x928374, 0x8EC07C, 0xFABD2F, 0xD3869B, 0xFE8019, 0x83A598, 0xA89984, 0xFE8019, 0xFB4934, 0xFABD2F, 0x8EC07C, 0xEBDBB2],
     [0x9D0006, 0x79740E, 0x928374, 0x427B58, 0xB57614, 0x8F3F71, 0xAF3A03, 0x076678, 0x7C6F64, 0xAF3A03, 0x9D0006, 0xB57614, 0x427B58, 0x3C3836]),
    ("Solarized",
     [0x859900, 0x2AA198, 0x657B83, 0x268BD2, 0xB58900, 0xD33682, 0x859900, 0x268BD2, 0x93A1A1, 0xCB4B16, 0xCB4B16, 0xB58900, 0x6C71C4, 0x93A1A1],
     [0x859900, 0x2AA198, 0x93A1A1, 0x268BD2, 0xB58900, 0xD33682, 0x859900, 0x268BD2, 0x657B83, 0xCB4B16, 0xCB4B16, 0xB58900, 0x6C71C4, 0x586E75]),
    ("Tokyo Night",
     [0xBB9AF7, 0x9ECE6A, 0x565F89, 0x7AA2F7, 0x2AC3DE, 0xFF9E64, 0x89DDFF, 0x73DACA, 0x9AA5CE, 0x89DDFF, 0xF7768E, 0x2AC3DE, 0x73DACA, 0xC0CAF5],
     [0x7847BD, 0x587539, 0x848CB5, 0x2E7DE9, 0x007197, 0xB15C00, 0x006A83, 0x387068, 0x6172B0, 0x006A83, 0xF52A65, 0x007197, 0x387068, 0x3760BF]),
];

/// Label of the empty syntax-theme setting.
pub const SYNTAX_MATCH: &str = "Match palette";

/// The chosen syntax theme; empty matches the palette family.
static SYNTAX: Mutex<String> = Mutex::new(String::new());

/// Syntax colours for code blocks and the Files viewer. Names are gpui-kit highlight names.
fn highlight(dark: bool) -> Value {
    let chosen = SYNTAX.lock().map(|s| s.clone()).unwrap_or_default();
    let name = match (chosen.as_str(), family()) {
        ("", PaletteChoice::Catppuccin) => "Catppuccin",
        ("", PaletteChoice::Neutral) => "GitHub",
        (n, _) => n,
    };
    let (_, d, l) = SYNTAX_THEMES
        .iter()
        .find(|(n, ..)| *n == name)
        .unwrap_or(&SYNTAX_THEMES[0]);
    let [
        kw,
        string,
        comment,
        func,
        ty,
        num,
        op,
        prop,
        punct,
        escape,
        title,
        ctor,
        variant,
        var,
    ] = if dark { *d } else { *l };
    let c = |v: u32| json!({ "color": format!("#{v:06X}") });
    json!({ "syntax": {
        "keyword": c(kw), "preproc": c(kw), "tag": c(kw),
        "string": c(string), "string.special": c(string), "text.literal": c(string),
        "comment": { "color": format!("#{comment:06X}"), "font_style": "italic" },
        "comment.doc": { "color": format!("#{comment:06X}"), "font_style": "italic" },
        "function": c(func), "link_uri": c(func),
        "type": c(ty), "attribute": c(ty), "enum": c(ty),
        "number": c(num), "boolean": c(num), "constant": c(num),
        "operator": c(op), "property": c(prop), "label": c(prop),
        "punctuation": c(punct), "punctuation.bracket": c(punct), "punctuation.delimiter": c(punct),
        "string.escape": c(escape), "string.regex": c(escape), "punctuation.special": c(escape),
        "title": c(title), "constructor": c(ctor), "variant": c(variant),
        "variable": c(var), "variable.special": c(title),
    }})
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
        "font.family": sans().to_string(),
        "mono_font.family": mono().to_string(),
        "mono_font.size": 13.,
        "radius": 6,
        "radius.lg": 8,
        "shadow": false,
        "colors": colors,
        "highlight": highlight(dark),
    }))
    .expect("valid theme config")
}

/// gpui-kit's assets, plus the bundled Inter and JetBrains Mono under the two paths GPUI's SVG
/// renderer loads its fonts from. That renderer has its own font database (system fonts and
/// those two files), so without this diagrams fall back to Arial or Segoe UI.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        match path {
            "fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf" => Ok(Some(Cow::Borrowed(FONTS[0]))),
            "fonts/lilex/Lilex-Regular.ttf" => Ok(Some(Cow::Borrowed(FONTS[3]))),
            // The app mark (16-24 px cut), drawn in colour as the sidebar badge.
            "icons/bunshn.svg" => Ok(Some(Cow::Borrowed(include_bytes!(
                "../assets/icon/bunshn-small.svg"
            )))),
            // Harness marks (assets/harness/NOTICE.txt), drawn as icons like any other.
            "icons/harness-claude.svg" => Ok(Some(Cow::Borrowed(include_bytes!(
                "../assets/harness/claude.svg"
            )))),
            "icons/harness-codex.svg" => Ok(Some(Cow::Borrowed(include_bytes!(
                "../assets/harness/codex.svg"
            )))),
            "icons/harness-grok.svg" => Ok(Some(Cow::Borrowed(include_bytes!(
                "../assets/harness/grok.svg"
            )))),
            "icons/harness-opencode.svg" => Ok(Some(Cow::Borrowed(include_bytes!(
                "../assets/harness/opencode.svg"
            )))),
            _ => assets::AllAssets.load(path),
        }
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        assets::AllAssets.list(path)
    }
}

const FONTS: [&[u8]; 6] = [
    include_bytes!("../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-SemiBold.ttf"),
];

/// Register the bundled fonts and the light and dark themes of `family`, then apply `choice`.
/// Empty font names are the bundled ones. Call after `init`.
pub fn install(s: &Settings, cx: &mut App) {
    if let Err(e) = cx
        .text_system()
        .add_fonts(FONTS.iter().map(|f| Cow::Borrowed(*f)).collect())
    {
        eprintln!("font registration failed: {e:#}");
    }
    set_style(s, cx);
}

/// Apply the theme, palette family and fonts of `s`.
pub fn set_style(s: &Settings, cx: &mut App) {
    FAMILY.store(s.palette as u8, Ordering::Relaxed);
    if let Ok(mut t) = SYNTAX.lock() {
        t.clone_from(&s.syntax_theme);
    }
    let named = |n: &str| (!n.is_empty()).then(|| SharedString::from(n.to_owned()));
    if let Ok(mut f) = CODE_FONT.lock() {
        *f = named(&s.code_font);
    }
    if let Ok(mut f) = UI_FONT.lock() {
        *f = named(&s.ui_font);
    }
    DIAGRAM_CODE.store(s.diagram_font == DiagramFont::Code, Ordering::Relaxed);
    CODE_BLOCK_SIZE.store(s.code_block_size.to_bits(), Ordering::Relaxed);
    let choice = s.theme;
    let names = match s.palette {
        PaletteChoice::Catppuccin => ("Catppuccin Latte", "Catppuccin Mocha"),
        PaletteChoice::Neutral => ("Neutral Light", "Neutral Dark"),
    };
    let (light, dark) = (
        Rc::new(config(names.0, false, roles(false))),
        Rc::new(config(names.1, true, roles(true))),
    );
    {
        let t = Theme::global_mut(cx);
        t.light_theme = light;
        t.dark_theme = dark;
    }
    apply(choice, cx);
}

/// Font families installed on this machine, plus the bundled UI font, sorted.
pub fn ui_fonts(cx: &App) -> Vec<String> {
    let mut v = cx.text_system().all_font_names();
    v.push(SANS.to_owned());
    v.sort_unstable();
    v.dedup();
    v
}

/// Monospace families installed on this machine, plus the bundled one, sorted.
pub fn code_fonts(cx: &App) -> Vec<String> {
    const WORDS: [&str; 7] = [
        "mono",
        "code",
        "consolas",
        "console",
        "courier",
        "menlo",
        "monospace",
    ];
    let mut v: Vec<String> = cx
        .text_system()
        .all_font_names()
        .into_iter()
        .filter(|n| {
            n.to_lowercase()
                .split([' ', '-'])
                .any(|w| WORDS.contains(&w) || w.ends_with("mono"))
        })
        .collect();
    v.push(MONO.to_owned());
    v.sort_unstable();
    v.dedup();
    v
}

/// Switch to `choice`; `System` follows the OS light/dark setting.
pub fn apply(choice: ThemeChoice, cx: &mut App) {
    let mode = match choice {
        ThemeChoice::Mocha => ThemeMode::Dark,
        ThemeChoice::Latte => ThemeMode::Light,
        ThemeChoice::System => cx.window_appearance().into(),
    };
    Theme::change(mode, None, cx);
    if let Ok(mut h) = HIGHLIGHT.lock() {
        *h = Some(cx.theme().highlight_theme.clone());
    }
}

static HIGHLIGHT: Mutex<Option<Arc<HighlightTheme>>> = Mutex::new(None);

/// The active theme's syntax colours, for markdown code blocks (gpui-kit's `TextView`
/// defaults to its own light set).
pub fn highlight_theme() -> Arc<HighlightTheme> {
    HIGHLIGHT
        .lock()
        .ok()
        .and_then(|h| h.clone())
        .unwrap_or_else(HighlightTheme::default_dark)
}
