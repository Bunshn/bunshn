//! The commands and their shortcuts: one table of defaults, over which go the user's own keys
//! (`Settings::keys`). Menus, tooltips and the palette ask `hint`; Settings > Shortcuts
//! (`keys.rs`) changes them.

use std::collections::BTreeMap;

use gpui_kit::*;

use crate::BunshnApp;

/// Keys by command name. A command that is not in it has its default ones; a name this version
/// does not know is kept.
pub type Keys = BTreeMap<String, Vec<String>>;

/// `Command "name in the settings" "Label" [default keys] [those on macOS]`, in the order of the
/// list. On macOS Ctrl stays free for the shell.
macro_rules! commands {
    ($($cmd:ident $id:literal $label:literal [$($key:literal),*] [$($mac:literal),*])*) => {
        /// Everything a key (or the palette) can trigger.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Cmd { $($cmd),* }

        actions!(bunshn, [$($cmd),*]);

        impl Cmd {
            pub const ALL: &[Cmd] = &[$(Cmd::$cmd),*];

            /// Its name in the settings file.
            pub fn id(self) -> &'static str {
                match self { $(Cmd::$cmd => $id),* }
            }

            pub fn label(self) -> &'static str {
                match self { $(Cmd::$cmd => $label),* }
            }

            /// The first one is shown in tooltips.
            pub fn defaults(self) -> &'static [&'static str] {
                self.defaults_on(MAC)
            }

            fn defaults_on(self, mac: bool) -> &'static [&'static str] {
                match self { $(Cmd::$cmd => if mac { &[$($mac),*] } else { &[$($key),*] }),* }
            }

            /// Done in the window in front; the others are about the main one.
            pub fn for_every_window(self) -> bool {
                use Cmd::*;
                matches!(
                    self,
                    Settings | ToggleTheme | ZoomIn | ZoomOut | ZoomReset | SaveFile | MoveTool
                )
            }

            fn action(self) -> Box<dyn Action> {
                match self { $(Cmd::$cmd => Box::new($cmd)),* }
            }
        }

        /// Route the actions to `BunshnApp::run` on the app's root element.
        pub fn handlers(root: Div, cx: &mut Context<BunshnApp>) -> Div {
            $(let root = root.on_action(cx.listener(|app, _: &$cmd, window, cx| {
                app.run(Cmd::$cmd, window, cx)
            }));)*
            root
        }
    };
}

commands! {
    NewThread "new-thread" "New thread" ["ctrl-n"] ["cmd-n"]
    Palette "palette" "Command palette" ["ctrl-k", "ctrl-p"] ["cmd-k", "cmd-p"]
    Settings "settings" "Open settings" ["ctrl-,"] ["cmd-,"]
    Overview "overview" "Observability" ["ctrl-shift-o"] ["cmd-shift-o"]
    Automations "automations" "Automations" ["ctrl-shift-a"] ["cmd-shift-a"]
    NextNeeding "next-needing" "Next thread that needs you" ["ctrl-shift-n"] ["cmd-shift-n"]
    SideChat "side-chat" "Side chat about this thread" ["ctrl-shift-b"] ["cmd-shift-b"]
    OpenEditor "open-editor" "Open in the last used editor" ["ctrl-shift-e"] ["cmd-shift-e"]
    SaveFile "save-file" "Save the file" ["ctrl-s"] ["cmd-s"]
    Find "find" "Find in thread" ["ctrl-f"] ["cmd-f"]
    Stop "stop" "Stop the running turn" ["ctrl-."] ["cmd-."]
    PickModel "pick-model" "Pick harness and model" ["ctrl-shift-m"] ["cmd-shift-m"]
    Dictate "dictate" "Dictate into the message box" ["ctrl-shift-space"] ["cmd-shift-space"]
    ReadAloud "read-aloud" "Read the last reply aloud, or stop" ["ctrl-shift-r"] ["cmd-shift-r"]
    ToggleSidebar "toggle-sidebar" "Toggle sidebar" ["ctrl-b"] ["cmd-b"]
    ToggleDetails "toggle-details" "Show or hide the tools beside the chat" ["ctrl-shift-d"] ["cmd-shift-d"]
    ToggleSide "toggle-side" "Show or hide the chat's panel" ["ctrl-shift-s"] ["cmd-shift-s"]
    MoveTool "move-tool" "Tool to its own window, or back beside the chat" ["ctrl-shift-p"] ["cmd-shift-p"]
    ToggleDiff "toggle-diff" "Show or hide Changes" ["ctrl-shift-g"] ["cmd-shift-g"]
    // Cmd+` is the system's, for the windows of an app.
    ToggleTerminal "toggle-terminal" "Toggle terminal" ["ctrl-`", "ctrl-j"] ["cmd-j", "ctrl-`"]
    ToggleTheme "toggle-theme" "Toggle theme" ["ctrl-shift-l"] ["cmd-shift-l"]
    NextPanel "next-panel" "Next part of the window" ["f6"] ["f6"]
    PrevPanel "previous-panel" "Previous part of the window" ["shift-f6"] ["shift-f6"]
    ClosePanel "close-panel" "Close the tool or thread panel" ["ctrl-w"] ["cmd-w"]
    EnlargePanel "enlarge-panel" "Enlarge the thread panel, or back" ["shift-escape"] ["shift-escape"]
    ZoomIn "zoom-in" "Zoom in" ["ctrl-=", "ctrl-+"] ["cmd-=", "cmd-+"]
    ZoomOut "zoom-out" "Zoom out" ["ctrl--"] ["cmd--"]
    ZoomReset "zoom-reset" "Reset zoom" ["ctrl-0"] ["cmd-0"]
}

const MAC: bool = cfg!(target_os = "macos");

/// Zoom with Super too, whatever the list says, where the OS usually keeps these. On macOS they
/// are in the list.
const ALSO: [(Cmd, &str); 4] = [
    (Cmd::ZoomIn, "cmd-="),
    (Cmd::ZoomIn, "cmd-+"),
    (Cmd::ZoomOut, "cmd--"),
    (Cmd::ZoomReset, "cmd-0"),
];

/// The key that sends the other way (`flow.rs`); gpui-kit binds it.
pub const OTHER_ENTER: &str = if MAC { "Cmd+Enter" } else { "Ctrl+Enter" };

pub fn parse(keys: &str) -> Option<Keystroke> {
    // One press, never a sequence. The OS matters only for an alias that Bunshn never writes.
    let one = !keys.contains(char::is_whitespace);
    let os = if MAC {
        OperatingSystem::Mac
    } else if cfg!(windows) {
        OperatingSystem::Windows
    } else {
        OperatingSystem::Linux
    };
    one.then(|| Keystroke::parse_with_os(keys, os).ok())
        .flatten()
}

/// As the settings file has it; the same on every OS.
pub fn written(ks: &Keystroke) -> String {
    let m = &ks.modifiers;
    let mods = [
        (m.control, "ctrl-"),
        (m.platform, "cmd-"),
        (m.alt, "alt-"),
        (m.shift, "shift-"),
    ];
    let mods = mods.iter().filter(|(on, _)| *on).map(|(_, s)| *s);
    mods.chain([ks.key.as_str()]).collect()
}

/// "Ctrl+Shift+Space".
pub fn label(keys: &str) -> String {
    let Some(ks) = parse(keys) else {
        return keys.to_owned();
    };
    let m = &ks.modifiers;
    let own = if MAC {
        "Cmd+"
    } else if cfg!(windows) {
        "Win+"
    } else {
        "Super+"
    };
    let mods = [
        (m.control, "Ctrl+"),
        (m.platform, own),
        (m.alt, "Alt+"),
        (m.shift, "Shift+"),
    ];
    let key = match ks.key.as_str() {
        "pageup" => "Page Up".to_owned(),
        "pagedown" => "Page Down".to_owned(),
        k => {
            let mut c = k.chars();
            let first = c.next().map(char::to_uppercase).into_iter().flatten();
            first.chain(c).collect()
        }
    };
    let mods = mods.iter().filter(|(on, _)| *on).map(|(_, s)| *s);
    mods.chain([key.as_str()]).collect()
}

/// Ctrl with a letter: a shell needs these (readline), so inside the terminal they go to it.
/// Not Ctrl+J, which is only another Enter there and closes the terminal here.
pub fn for_shell(keys: &str) -> bool {
    let key = keys.strip_prefix("ctrl-").unwrap_or_default();
    key.len() == 1 && key != "j" && key.as_bytes()[0].is_ascii_lowercase()
}

/// The keys each command has. The user's own come first: a default that one of them uses is
/// gone, also when a newer Bunshn brings it.
pub fn active(own: &Keys) -> Vec<(Cmd, Vec<String>)> {
    let mut taken: Vec<String> = Vec::new();
    let mut free = |keys: String| {
        let new = !taken.contains(&keys);
        new.then(|| taken.push(keys.clone())).map(|()| keys)
    };
    let mine = |c: &Cmd| own.get(c.id());
    let mut all: Vec<(Cmd, Vec<String>)> = Vec::new();
    for c in Cmd::ALL {
        // One that this version cannot read stays in the file.
        let keys = mine(c).into_iter().flatten().filter_map(|k| parse(k));
        all.push((*c, keys.filter_map(|k| free(written(&k))).collect()));
    }
    for (c, keys) in all.iter_mut().filter(|(c, _)| mine(c).is_none()) {
        let defaults = c.defaults().iter().map(|k| (*k).to_owned());
        *keys = defaults.filter_map(&mut free).collect();
    }
    all
}

/// Give `cmd` these keys, and take them from the command that has them.
pub fn give(own: &mut Keys, cmd: Cmd, keys: Vec<String>) {
    for (other, mut has) in active(own) {
        // Another's default needs no entry: `active` leaves it out, and it is back once free.
        if other != cmd && own.contains_key(other.id()) {
            has.retain(|k| !keys.contains(k));
            own.insert(other.id().to_owned(), has);
        }
    }
    if keys == cmd.defaults() {
        own.remove(cmd.id());
    } else {
        own.insert(cmd.id().to_owned(), keys);
    }
}

struct Bound {
    /// The components' own bindings.
    base: Vec<KeyBinding>,
    active: Vec<(Cmd, Vec<String>)>,
}

impl Global for Bound {}

/// The keys of `cmd`.
pub fn keys_of(cmd: Cmd, cx: &App) -> &[String] {
    let bound = cx.try_global::<Bound>();
    let has = bound.and_then(|b| b.active.iter().find(|(c, _)| *c == cmd));
    has.map_or(&[], |(_, keys)| keys)
}

/// The label of a command's shortcut, if it has one.
pub fn hint(cmd: Cmd, cx: &App) -> Option<String> {
    keys_of(cmd, cx).first().map(|k| label(k))
}

/// "Stop (Ctrl+.)", or only the text without a shortcut.
pub fn with_hint(text: &str, cmd: Cmd, cx: &App) -> String {
    match hint(cmd, cx) {
        Some(k) => format!("{text} ({k})"),
        None => text.to_owned(),
    }
}

/// A text box does something else with these keys and would get them first.
pub fn text_box_has(ks: &Keystroke, cx: &App) -> bool {
    let Ok(input) = KeyContext::parse("Input") else {
        return false;
    };
    cx.try_global::<Bound>().is_some_and(|b| {
        b.base.iter().any(|b| {
            let same = matches!(b.keystrokes(), [k] if ks.should_match(k));
            let there = b.predicate();
            same && there.is_some_and(|p| p.eval(std::slice::from_ref(&input)))
        })
    })
}

/// Bind the keys, in place of those bound before.
pub fn bind(own: &Keys, cx: &mut App) {
    let base = match cx.try_global::<Bound>() {
        Some(b) => b.base.clone(),
        None => cx.key_bindings().borrow().bindings().cloned().collect(),
    };
    let active = active(own);
    let shell = KeyBindingContextPredicate::parse("!Terminal").ok();
    let shell = shell.map(std::rc::Rc::new);
    let mine = active.iter().flat_map(|(c, keys)| {
        let keys = keys.iter().map(String::as_str);
        let also = ALSO.iter().filter(move |(a, _)| !MAC && a == c);
        let also = also.map(|(_, k)| *k);
        keys.chain(also).map(|k| (*c, k))
    });
    let bindings: Vec<_> = mine
        .filter_map(|(c, k)| {
            let ctx = shell.clone().filter(|_| for_shell(k));
            KeyBinding::load(k, c.action(), ctx, false, None, cx).ok()
        })
        .collect();
    cx.clear_key_bindings();
    let commit = KeyBinding::new("enter", NoAction, Some(crate::git::COMMIT_CONTEXT));
    cx.bind_keys(base.iter().cloned().chain(bindings).chain([commit]));
    cx.set_global(Bound { base, active });
}

/// "ctrl-b" as this OS has it, for tests: "cmd-b" on macOS.
#[cfg(test)]
pub fn here(keys: &str) -> String {
    keys.replace("ctrl-", if MAC { "cmd-" } else { "ctrl-" })
}

#[cfg(test)]
mod tests {
    use super::{Cmd, Keys, active, for_shell, give, here, label, parse, written};

    fn has(own: &Keys, cmd: Cmd) -> Vec<String> {
        let all = active(own);
        all.into_iter().find(|(c, _)| *c == cmd).unwrap().1
    }

    // gpui-kit's glob import has its own `test` attribute.
    #[core::prelude::v1::test]
    fn every_command_has_a_name_and_keys_that_parse_and_no_other_has() {
        for mac in [false, true] {
            let mut keys = Vec::new();
            for c in Cmd::ALL {
                assert_eq!(Cmd::ALL.iter().filter(|o| o.id() == c.id()).count(), 1);
                assert!(!c.defaults_on(mac).is_empty(), "{c:?}");
                for k in c.defaults_on(mac) {
                    assert_eq!(&written(&parse(k).expect(k)), k);
                    assert!(!keys.contains(k), "{k} is there twice");
                    keys.push(k);
                }
            }
        }
        for c in Cmd::ALL {
            assert_eq!(has(&Keys::new(), *c), c.defaults());
        }
        assert_eq!(label("ctrl-shift-space"), "Ctrl+Shift+Space");
        assert_eq!(label("ctrl--"), "Ctrl+-");
        assert_eq!(label("ctrl-alt-d"), "Ctrl+Alt+D");
        assert_eq!(label("f8"), "F8");
    }

    #[core::prelude::v1::test]
    fn a_key_moves_and_comes_back() {
        let mut own = Keys::new();
        give(&mut own, Cmd::SideChat, vec![here("ctrl-b")]);
        assert_eq!(has(&own, Cmd::SideChat), [here("ctrl-b")]);
        assert!(has(&own, Cmd::ToggleSidebar).is_empty());
        // From a command with keys of its own, which keeps the others.
        give(&mut own, Cmd::Stop, vec!["f8".into(), "f9".into()]);
        give(&mut own, Cmd::Dictate, vec!["f8".into()]);
        assert_eq!(has(&own, Cmd::Stop), ["f9"]);
        // The default again is no entry, and what it gave up is back where it was.
        give(&mut own, Cmd::SideChat, vec![here("ctrl-shift-b")]);
        assert!(!own.contains_key("side-chat"));
        assert_eq!(has(&own, Cmd::ToggleSidebar), [here("ctrl-b")]);
        // None at all is a choice too.
        give(&mut own, Cmd::Find, vec![]);
        assert!(has(&own, Cmd::Find).is_empty());
    }

    #[core::prelude::v1::test]
    fn a_file_of_another_version_or_hand_is_read() {
        // It asks for a default key of a command that this version brings, for one key twice,
        // for nonsense, and for a command that is not known here.
        let file = r#"{"stop": ["ctrl-f", "Ctrl-Shift-Q"], "dictate": ["ctrl-f", "f7", "a-b-c"],
                       "not-yet": ["ctrl-k"]}"#;
        let own: Keys = serde_json::from_str(&here(&file.to_lowercase())).unwrap();
        assert!(has(&own, Cmd::Find).is_empty(), "the user's stays");
        assert_eq!(has(&own, Cmd::Stop), [here("ctrl-f"), here("ctrl-shift-q")]);
        assert_eq!(has(&own, Cmd::Dictate), ["f7"]);
        assert_eq!(has(&own, Cmd::Palette), [here("ctrl-k"), here("ctrl-p")]);
        let mut own = own;
        give(&mut own, Cmd::ZoomIn, vec!["f5".into()]);
        assert_eq!(
            own["not-yet"],
            [here("ctrl-k")],
            "kept for the version that has it"
        );
    }

    #[core::prelude::v1::test]
    fn the_shell_gets_ctrl_with_a_letter() {
        for k in ["ctrl-n", "ctrl-b", "ctrl-t"] {
            assert!(for_shell(k), "{k}");
        }
        for k in [
            "ctrl-j",
            "ctrl-`",
            "ctrl-shift-t",
            "alt-t",
            "ctrl-alt-t",
            "f8",
            "ctrl-0",
        ] {
            assert!(!for_shell(k), "{k}");
        }
    }
}
