//! The one keymap table. Change a shortcut here; the palette hints and tooltips follow.
//! These are placeholders mirroring t3code where known.

use gpui_kit::*;

use crate::TernApp;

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
];

actions!(
    tern,
    [
        NewThread,
        OpenPalette,
        OpenSettings,
        ToggleTheme,
        ToggleSidebar,
        ToggleDetails,
        ToggleDiff
    ]
);

/// The label of a command's shortcut, if it has one.
pub fn hint(cmd: Cmd) -> Option<&'static str> {
    KEYMAP.iter().find(|(c, ..)| *c == cmd).map(|(.., l)| *l)
}

fn binding(cmd: Cmd, keys: &'static str) -> KeyBinding {
    match cmd {
        Cmd::NewThread => KeyBinding::new(keys, NewThread, None),
        Cmd::Palette => KeyBinding::new(keys, OpenPalette, None),
        Cmd::Settings => KeyBinding::new(keys, OpenSettings, None),
        Cmd::ToggleTheme => KeyBinding::new(keys, ToggleTheme, None),
        Cmd::ToggleSidebar => KeyBinding::new(keys, ToggleSidebar, None),
        Cmd::ToggleDetails => KeyBinding::new(keys, ToggleDetails, None),
        Cmd::ToggleDiff => KeyBinding::new(keys, ToggleDiff, None),
    }
}

/// Bind every key of the table.
pub fn bind(cx: &mut App) {
    cx.bind_keys(KEYMAP.iter().map(|(c, k, _)| binding(*c, k)));
}

/// Route the actions to `TernApp::run` on the app's root element.
pub fn handlers(root: Div, cx: &mut Context<TernApp>) -> Div {
    fn on<A: Action>(root: Div, cmd: Cmd, cx: &mut Context<TernApp>) -> Div {
        root.on_action(cx.listener(move |app, _: &A, window, cx| app.run(cmd, window, cx)))
    }
    let root = on::<NewThread>(root, Cmd::NewThread, cx);
    let root = on::<OpenPalette>(root, Cmd::Palette, cx);
    let root = on::<OpenSettings>(root, Cmd::Settings, cx);
    let root = on::<ToggleTheme>(root, Cmd::ToggleTheme, cx);
    let root = on::<ToggleSidebar>(root, Cmd::ToggleSidebar, cx);
    let root = on::<ToggleDetails>(root, Cmd::ToggleDetails, cx);
    on::<ToggleDiff>(root, Cmd::ToggleDiff, cx)
}
