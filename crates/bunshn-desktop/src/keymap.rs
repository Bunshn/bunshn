//! The one keymap table. Change a shortcut here; the palette hints and tooltips follow.
//! These are placeholders using common defaults.

use gpui_kit::*;

use crate::BunshnApp;

/// Everything a key (or the palette) can trigger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    NewThread,
    Palette,
    Settings,
    ToggleTheme,
    ToggleSidebar,
    ToggleDetails,
    ToggleDiff,
    ToggleTerminal,
    Dictate,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    Overview,
    Stop,
    PickModel,
    Find,
    NextNeeding,
    SideChat,
    OpenEditor,
}

/// `(command, gpui keystroke, label)`. A command may appear twice; the first label is shown.
pub const KEYMAP: &[(Cmd, &str, &str)] = &[
    (Cmd::NewThread, "ctrl-n", "Ctrl+N"),
    (Cmd::Palette, "ctrl-k", "Ctrl+K"),
    (Cmd::Palette, "ctrl-p", "Ctrl+P"),
    (Cmd::Settings, "ctrl-,", "Ctrl+,"),
    (Cmd::ToggleTheme, "ctrl-shift-l", "Ctrl+Shift+L"),
    (Cmd::ToggleSidebar, "ctrl-b", "Ctrl+B"),
    (Cmd::ToggleDetails, "ctrl-shift-d", "Ctrl+Shift+D"),
    (Cmd::ToggleDiff, "ctrl-shift-g", "Ctrl+Shift+G"),
    (Cmd::ToggleTerminal, "ctrl-`", "Ctrl+`"),
    (Cmd::ToggleTerminal, "ctrl-j", "Ctrl+J"),
    (Cmd::Dictate, "ctrl-shift-space", "Ctrl+Shift+Space"),
    (Cmd::ZoomIn, "ctrl-=", "Ctrl+="),
    (Cmd::ZoomIn, "ctrl-+", "Ctrl++"),
    (Cmd::ZoomOut, "ctrl--", "Ctrl+-"),
    (Cmd::ZoomReset, "ctrl-0", "Ctrl+0"),
    (Cmd::Overview, "ctrl-shift-o", "Ctrl+Shift+O"),
    (Cmd::Stop, "ctrl-.", "Ctrl+."),
    (Cmd::PickModel, "ctrl-shift-m", "Ctrl+Shift+M"),
    (Cmd::Find, "ctrl-f", "Ctrl+F"),
    (Cmd::NextNeeding, "ctrl-shift-n", "Ctrl+Shift+N"),
    (Cmd::SideChat, "ctrl-shift-b", "Ctrl+Shift+B"),
    (Cmd::OpenEditor, "ctrl-shift-e", "Ctrl+Shift+E"),
    // Cmd on macOS (Super elsewhere, where the OS usually keeps these).
    (Cmd::ZoomIn, "cmd-=", "Cmd+="),
    (Cmd::ZoomIn, "cmd-+", "Cmd++"),
    (Cmd::ZoomOut, "cmd--", "Cmd+-"),
    (Cmd::ZoomReset, "cmd-0", "Cmd+0"),
];

actions!(
    bunshn,
    [
        NewThread,
        OpenPalette,
        OpenSettings,
        ToggleTheme,
        ToggleSidebar,
        ToggleDetails,
        ToggleDiff,
        ToggleTerminal,
        Dictate,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        Overview,
        Stop,
        PickModel,
        Find,
        NextNeeding,
        SideChat,
        OpenEditor
    ]
);

/// The label of a command's shortcut, if it has one.
pub fn hint(cmd: Cmd) -> Option<&'static str> {
    KEYMAP.iter().find(|(c, ..)| *c == cmd).map(|(.., l)| *l)
}

/// Keys a shell needs (readline's Ctrl+N/P/B/K/F): inside the terminal they go to the shell.
const SHELL_KEYS: [&str; 5] = ["ctrl-n", "ctrl-p", "ctrl-b", "ctrl-k", "ctrl-f"];

fn binding(cmd: Cmd, keys: &'static str) -> KeyBinding {
    let ctx = SHELL_KEYS.contains(&keys).then_some("!Terminal");
    match cmd {
        Cmd::NewThread => KeyBinding::new(keys, NewThread, ctx),
        Cmd::Palette => KeyBinding::new(keys, OpenPalette, ctx),
        Cmd::Settings => KeyBinding::new(keys, OpenSettings, ctx),
        Cmd::ToggleTheme => KeyBinding::new(keys, ToggleTheme, ctx),
        Cmd::ToggleSidebar => KeyBinding::new(keys, ToggleSidebar, ctx),
        Cmd::ToggleDetails => KeyBinding::new(keys, ToggleDetails, ctx),
        Cmd::ToggleDiff => KeyBinding::new(keys, ToggleDiff, ctx),
        Cmd::ToggleTerminal => KeyBinding::new(keys, ToggleTerminal, ctx),
        Cmd::Dictate => KeyBinding::new(keys, Dictate, ctx),
        Cmd::ZoomIn => KeyBinding::new(keys, ZoomIn, ctx),
        Cmd::ZoomOut => KeyBinding::new(keys, ZoomOut, ctx),
        Cmd::ZoomReset => KeyBinding::new(keys, ZoomReset, ctx),
        Cmd::Overview => KeyBinding::new(keys, Overview, ctx),
        Cmd::Stop => KeyBinding::new(keys, Stop, ctx),
        Cmd::PickModel => KeyBinding::new(keys, PickModel, ctx),
        Cmd::Find => KeyBinding::new(keys, Find, ctx),
        Cmd::NextNeeding => KeyBinding::new(keys, NextNeeding, ctx),
        Cmd::SideChat => KeyBinding::new(keys, SideChat, ctx),
        Cmd::OpenEditor => KeyBinding::new(keys, OpenEditor, ctx),
    }
}

/// Bind every key of the table.
pub fn bind(cx: &mut App) {
    cx.bind_keys(KEYMAP.iter().map(|(c, k, _)| binding(*c, k)));
}

/// Route the actions to `BunshnApp::run` on the app's root element.
pub fn handlers(root: Div, cx: &mut Context<BunshnApp>) -> Div {
    fn on<A: Action>(root: Div, cmd: Cmd, cx: &mut Context<BunshnApp>) -> Div {
        root.on_action(cx.listener(move |app, _: &A, window, cx| app.run(cmd, window, cx)))
    }
    let root = on::<NewThread>(root, Cmd::NewThread, cx);
    let root = on::<OpenPalette>(root, Cmd::Palette, cx);
    let root = on::<OpenSettings>(root, Cmd::Settings, cx);
    let root = on::<ToggleTheme>(root, Cmd::ToggleTheme, cx);
    let root = on::<ToggleSidebar>(root, Cmd::ToggleSidebar, cx);
    let root = on::<ToggleDetails>(root, Cmd::ToggleDetails, cx);
    let root = on::<ToggleDiff>(root, Cmd::ToggleDiff, cx);
    let root = on::<ToggleTerminal>(root, Cmd::ToggleTerminal, cx);
    let root = on::<Dictate>(root, Cmd::Dictate, cx);
    let root = on::<ZoomIn>(root, Cmd::ZoomIn, cx);
    let root = on::<ZoomOut>(root, Cmd::ZoomOut, cx);
    let root = on::<ZoomReset>(root, Cmd::ZoomReset, cx);
    let root = on::<Overview>(root, Cmd::Overview, cx);
    let root = on::<Stop>(root, Cmd::Stop, cx);
    let root = on::<PickModel>(root, Cmd::PickModel, cx);
    let root = on::<Find>(root, Cmd::Find, cx);
    let root = on::<NextNeeding>(root, Cmd::NextNeeding, cx);
    let root = on::<SideChat>(root, Cmd::SideChat, cx);
    on::<OpenEditor>(root, Cmd::OpenEditor, cx)
}

#[cfg(test)]
mod tests {
    // gpui-kit's glob import has its own `test` attribute.
    #[core::prelude::v1::test]
    fn every_shortcut_parses() {
        for (_, keys, _) in super::KEYMAP {
            assert!(gpui_kit::Keystroke::parse(keys).is_ok(), "{keys}");
        }
    }
}
