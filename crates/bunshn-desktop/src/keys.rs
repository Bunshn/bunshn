//! Settings > Keybindings: every command with its keys, and changing them by pressing new ones.

use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Selectable as _, Sizable as _, Size, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::keymap::{self, Cmd, for_shell, give, keys_of, label};
use crate::prefs::{self, Page, card, heading, row};
use crate::sidebar::icon;
use crate::theme::{Palette, glyph, text};
use crate::{BunshnApp, settings_window::SETTINGS, windows};

/// So long without a press, and the system may be keeping the keys for itself.
const SLOW: Duration = Duration::from_secs(5);

/// Keys that cannot change: they belong to the text box or the open card.
const FIXED: [(&str, &str); 8] = [
    ("Send the message", "Enter"),
    (
        "Steer instead of queue, or the other way",
        keymap::OTHER_ENTER,
    ),
    ("New line", "Shift+Enter"),
    ("Earlier prompts (empty composer)", "Up"),
    ("Allow the pending approval (empty composer)", "Enter"),
    ("Deny the pending approval", "Esc"),
    ("Close the palette, settings or search", "Esc"),
    ("Rename the thread", "Double-click title"),
];

/// What the pressed keys are for.
#[derive(Clone, Copy, PartialEq)]
enum For {
    /// To see what they do.
    Search,
    /// In place of the command's key at this index, or one more.
    Cmd(Cmd, Option<usize>),
}

enum Step {
    /// The next press counts. With what is wrong so far.
    Press(Option<&'static str>),
    /// These keys are another command's.
    Taken(String, Cmd),
}

pub struct KeysPage {
    search: Entity<InputState>,
    edit: Option<(For, Step)>,
    /// Counts the edits, so that an old timer finds its own gone.
    turn: u64,
    /// The keys just given to a command do not reach Bunshn from the terminal.
    shell: Option<(Cmd, String)>,
}

/// Why these keys cannot be a shortcut.
fn refused(ks: &Keystroke) -> Option<&'static str> {
    let m = &ks.modifiers;
    let key = ks.key.as_str();
    if matches!(
        key,
        "enter" | "escape" | "tab" | "up" | "down" | "left" | "right"
    ) {
        return Some("Enter, Esc, Tab and the arrows keep their meaning.");
    }
    let mac = cfg!(target_os = "macos");
    if mac && m.platform && matches!(key, "q" | "w" | "h" | "m") {
        return Some("macOS uses these keys for the app and its window.");
    }
    let f_key = key
        .strip_prefix('f')
        .is_some_and(|n| n.parse::<u8>().is_ok());
    if !(m.control || m.alt || m.platform || f_key) {
        return Some(if mac {
            "Add Cmd, Ctrl or Alt, or use an F-key."
        } else {
            "Add Ctrl or Alt, or use an F-key."
        });
    }
    // AltGr is Ctrl+Alt on Windows; on macOS Option alone types.
    let types = ks.key_char.as_deref().is_some_and(|c| c != key);
    if (m.control || mac) && m.alt && types {
        return Some("These keys type a character.");
    }
    let main = m.control || m.platform;
    // The terminal copies and pastes with Shift.
    let edits = matches!(key, "c" | "v") || !m.shift && matches!(key, "x" | "a") || key == "z";
    (main && !m.alt && edits).then_some("Copy, paste, cut, undo and select all keep their keys.")
}

fn search(window: &mut Window, cx: &mut Context<BunshnApp>) -> Entity<InputState> {
    let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
    cx.observe(&search, |_, _, cx| cx.notify()).detach();
    search
}

impl KeysPage {
    pub fn new(window: &mut Window, cx: &mut Context<BunshnApp>) -> Self {
        // Before any shortcut or text box sees the press.
        let app = cx.weak_entity();
        cx.intercept_keystrokes(move |ev, window, cx| {
            let ks = &ev.keystroke;
            let used = app.update(cx, |app, cx| app.key_pressed(ks, window, cx));
            if used.unwrap_or(false) {
                cx.stop_propagation();
            }
        })
        .detach();
        Self {
            search: search(window, cx),
            edit: None,
            turn: 0,
            shell: None,
        }
    }

    /// For another window.
    pub fn new_fields(&mut self, window: &mut Window, cx: &mut Context<BunshnApp>) {
        self.search = search(window, cx);
        (self.edit, self.shell) = (None, None);
    }
}

impl BunshnApp {
    fn ask_keys(&mut self, what: For, cx: &mut Context<Self>) {
        self.keys.edit = Some((what, Step::Press(None)));
        self.keys.shell = None;
        self.keys.turn += 1;
        let turn = self.keys.turn;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SLOW).await;
            this.update(cx, |app, cx| {
                if let Some((_, Step::Press(why @ None))) = &mut app.keys.edit
                    && app.keys.turn == turn
                {
                    *why = Some("Nothing yet. The system may be using these keys.");
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn drop_edit(&mut self, cx: &mut Context<Self>) {
        self.keys.edit = None;
        cx.notify();
    }

    /// Another window came to the front: what is pressed there is not for the page.
    pub(crate) fn keys_front(&mut self, cx: &mut Context<Self>) {
        let waits = matches!(self.keys.edit, Some((_, Step::Press(_))));
        if waits && windows::front(cx) != windows::find(SETTINGS, cx) {
            self.drop_edit(cx);
        }
    }

    /// A key while the page waits for one. Whether it was meant for the page.
    fn key_pressed(&mut self, ks: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((what, step)) = &mut self.keys.edit else {
            return false;
        };
        let here = Some(window.window_handle()) == windows::find(SETTINGS, cx);
        if !here || self.page != Page::Keybindings {
            self.keys.edit = None;
            return false;
        }
        let what = *what;
        let plain = !ks.modifiers.modified();
        if plain && ks.key == "escape" {
            self.drop_edit(cx);
            return true;
        }
        let Step::Press(why) = step else {
            return false;
        };
        if ks.is_modifier_key() {
            return true;
        }
        if plain && ks.key == "backspace" {
            if let For::Cmd(cmd, Some(at)) = what {
                let mut keys = keys_of(cmd, cx).to_vec();
                if at < keys.len() {
                    keys.remove(at);
                }
                self.set_keys(cmd, keys, cx);
            }
            self.drop_edit(cx);
            return true;
        }
        let keys = keymap::written(ks);
        let has = |c: &&Cmd| keys_of(**c, cx).contains(&keys);
        let holder = Cmd::ALL.iter().find(has).copied();
        let For::Cmd(cmd, at) = what else {
            self.drop_edit(cx);
            let search = self.keys.search.clone();
            search.update(cx, |s, cx| s.set_value(label(&keys), window, cx));
            return true;
        };
        let default = Cmd::ALL
            .iter()
            .any(|c| c.defaults().contains(&keys.as_str()));
        let box_has = !default && keymap::text_box_has(ks, cx);
        let no = refused(ks).or(box_has.then_some("The text box uses these keys."));
        if no.is_some() {
            *why = no;
            cx.notify();
            return true;
        }
        match holder {
            Some(other) if other != cmd => {
                self.keys.edit = Some((what, Step::Taken(keys, other)));
                cx.notify();
            }
            _ => self.use_keys(cmd, at, keys, cx),
        }
        true
    }

    fn use_keys(&mut self, cmd: Cmd, at: Option<usize>, keys: String, cx: &mut Context<Self>) {
        let mut all = keys_of(cmd, cx).to_vec();
        if !all.contains(&keys) {
            match at.and_then(|at| all.get_mut(at)) {
                Some(old) => *old = keys.clone(),
                None => all.push(keys.clone()),
            }
            self.set_keys(cmd, all, cx);
        }
        self.keys.shell = for_shell(&keys).then_some((cmd, keys));
        self.drop_edit(cx);
    }

    fn set_keys(&mut self, cmd: Cmd, keys: Vec<String>, cx: &mut Context<Self>) {
        give(&mut self.settings.keys, cmd, keys);
        self.keys_changed(cx);
    }

    fn keys_changed(&mut self, cx: &mut Context<Self>) {
        keymap::bind(&self.settings.keys, cx);
        #[cfg(target_os = "macos")]
        crate::mac::menus(cx);
        self.keys.shell = None;
        self.save_settings();
        cx.notify();
    }

    fn reset_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let app = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let app = app.clone();
            alert
                .title("Reset all shortcuts?")
                .description("Every command gets its default keys back.")
                .confirm()
                .ok_text("Reset")
                .cancel_text("Cancel")
                .on_ok(move |_, _, cx| {
                    app.update(cx, |app, cx| {
                        // What only another version knows stays.
                        let known = |id: &str| Cmd::ALL.iter().any(|c| c.id() == id);
                        app.settings.keys.retain(|id, _| !known(id));
                        app.keys_changed(cx);
                    });
                    true
                })
        });
    }

    fn own_keys(&self, cmd: Cmd) -> bool {
        self.settings.keys.contains_key(cmd.id())
    }

    /// Beside the page's title.
    pub(crate) fn render_reset_keys(&self, cx: &mut Context<Self>) -> Option<Button> {
        let any = Cmd::ALL.iter().any(|c| self.own_keys(*c));
        any.then(|| {
            Button::new("reset-keys")
                .label("Reset all")
                .ghost()
                .small()
                .on_click(cx.listener(|app, _, window, cx| app.reset_keys(window, cx)))
        })
    }

    pub(crate) fn page_keys(&self, pal: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let asks = matches!(self.keys.edit, Some((For::Search, _)));
        let typed = self.keys.search.read(cx).value().trim().to_lowercase();
        let found: Vec<Cmd> = {
            let labels = |c: Cmd| keys_of(c, cx).iter().map(|k| label(k).to_lowercase());
            // Pressed keys are looked for as they are: Ctrl+F is not in Ctrl+F8.
            let exact = Cmd::ALL.iter().any(|c| labels(*c).any(|l| l == typed));
            let hit = |c: &Cmd| {
                let mut keys = labels(*c);
                match exact {
                    true => keys.any(|l| l == typed),
                    false => {
                        c.label().to_lowercase().contains(&typed)
                            || keys.any(|l| l.contains(&typed))
                    }
                }
            };
            Cmd::ALL.iter().copied().filter(hit).collect()
        };
        let rows: Vec<_> = found.iter().map(|c| self.key_row(*c, pal, cx)).collect();
        let press = Button::new("press-keys")
            .icon(icon("keyboard"))
            .label(if asks { "Press keys…" } else { "Press keys" })
            .tooltip("Find what a shortcut does")
            .selected(asks)
            .on_click(cx.listener(|app, _, _, cx| match app.keys.edit {
                Some((For::Search, _)) => app.drop_edit(cx),
                _ => app.ask_keys(For::Search, cx),
            }));
        let slow = match &self.keys.edit {
            Some((For::Search, Step::Press(why))) => *why,
            _ => None,
        };
        div()
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .mt(px(14.))
                    .mb(px(16.))
                    .child(
                        div().flex_1().child(
                            Input::new(&self.keys.search)
                                .prefix(icon("search").with_size(Size::Size(px(glyph::MD))))
                                .cleanable(true),
                        ),
                    )
                    .child(press),
            )
            .children(slow.map(|w| warning(w.into(), pal).mb(px(16.))))
            .when(rows.is_empty(), |d| {
                d.child(
                    div()
                        .text_size(px(text::MD))
                        .text_color(pal.muted_fg)
                        .child("Nothing found"),
                )
            })
            .when(!rows.is_empty(), |d| d.child(card(pal, rows)))
            .when(typed.is_empty(), |d| {
                let fixed = FIXED.iter();
                let fixed = fixed.map(|(n, k)| row(pal, n, None, prefs::kbd(pal, k)));
                d.child(heading("Thread", pal))
                    .child(card(pal, fixed.collect()))
            })
            .into_any_element()
    }

    fn key_row(&self, cmd: Cmd, pal: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let own = self.own_keys(cmd);
        let edit = match &self.keys.edit {
            Some((For::Cmd(c, at), step)) if *c == cmd => Some((*at, step)),
            _ => None,
        };
        let this = cx.entity();
        let ask = |at: Option<usize>| {
            let this = this.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                this.update(cx, |app, cx| app.ask_keys(For::Cmd(cmd, at), cx))
            }
        };
        // The box that waits for keys, or shows the ones that are taken.
        let open = edit.map(|(_, step)| {
            let shown = match step {
                Step::Press(_) => "Press keys…".to_owned(),
                Step::Taken(keys, _) => label(keys),
            };
            chip(shown, pal)
                .border_color(pal.primary)
                .text_color(pal.foreground)
                .on_mouse_down_out(cx.listener(|app, _, _, cx| {
                    if matches!(app.keys.edit, Some((_, Step::Press(_)))) {
                        app.drop_edit(cx);
                    }
                }))
                .into_any_element()
        });
        let at = edit.map(|(at, _)| at);
        let keys = keys_of(cmd, cx).to_vec();
        let none = keys.is_empty();
        let mut open = open;
        let mut chips: Vec<AnyElement> = Vec::new();
        for (i, k) in keys.iter().enumerate() {
            if at == Some(Some(i)) {
                chips.extend(open.take());
                continue;
            }
            chips.push(
                chip(label(k), pal)
                    .id((cmd.id(), i))
                    .cursor_pointer()
                    .hover(|s| s.border_color(pal.muted_fg))
                    .when(own, |d| d.text_color(pal.foreground))
                    .on_click(ask(Some(i)))
                    .into_any_element(),
            );
        }
        let adding = open.is_some();
        chips.extend(open);
        let group = SharedString::from(format!("key-{}", cmd.id()));
        let add = (!adding).then(|| {
            div()
                // The rarer thing for a command with keys: the button comes with the mouse.
                .when(!none, |d| {
                    d.opacity(0.).group_hover(group.clone(), |s| s.opacity(1.))
                })
                .child(
                    Button::new(("key-add", cmd as usize))
                        .icon(icon("plus"))
                        .ghost()
                        .xsmall()
                        .tooltip("Add a shortcut")
                        .on_click(ask(None)),
                )
        });
        let back = own.then(|| {
            let default = cmd.defaults().iter().map(|k| label(k));
            let default = default.collect::<Vec<_>>().join(", ");
            Button::new(("key-back", cmd as usize))
                .icon(icon("undo-2"))
                .ghost()
                .xsmall()
                .tooltip(format!("Back to {default}"))
                .on_click(cx.listener(move |app, _, _, cx| {
                    app.settings.keys.remove(cmd.id());
                    app.keys.edit = None;
                    app.keys_changed(cx);
                }))
        });
        let control = div().flex().items_center().gap(px(6.));
        let control = match none {
            true => control.children(back).children(add),
            false => control.children(add).children(back),
        }
        .children(chips);
        let under = match edit {
            Some((_, Step::Press(why))) => why.map(|w| warning(w.into(), pal)),
            Some((at, Step::Taken(keys, by))) => {
                let text = format!("{} is {}.", label(keys), by.label());
                let keys = keys.clone();
                Some(
                    warning(text, pal)
                        .child(div().flex_1())
                        .child(
                            Button::new("use-key")
                                .label("Use it here")
                                .primary()
                                .small()
                                .on_click(cx.listener(move |app, _, _, cx| {
                                    app.use_keys(cmd, at, keys.clone(), cx)
                                })),
                        )
                        .child(
                            Button::new("leave-key")
                                .label("Cancel")
                                .ghost()
                                .small()
                                .on_click(cx.listener(|app, _, _, cx| app.drop_edit(cx))),
                        ),
                )
            }
            None => match &self.keys.shell {
                Some((c, k)) if *c == cmd => {
                    let text = format!("In the terminal, {} goes to the shell.", label(k));
                    Some(warning(text, pal))
                }
                _ => None,
            },
        };
        div()
            .group(group)
            .when(under.is_some(), |d| d.bg(pal.card))
            .child(row(pal, cmd.label(), None, control))
            .children(under.map(|u| u.px(px(16.)).pb(px(12.))))
            .into_any_element()
    }
}

fn chip(text: String, pal: &Palette) -> Div {
    prefs::kbd(pal, &text)
}

fn warning(text: String, pal: &Palette) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .text_size(px(crate::theme::text::SM))
        .text_color(pal.foreground)
        .child(
            icon("triangle-alert")
                .with_size(Size::Size(px(glyph::MD)))
                .text_color(pal.warning_fg),
        )
        .child(text)
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Focusable as _, Keystroke, TestAppContext, VisualTestContext};

    use super::{For, Step, refused};
    use crate::keymap::{self, Cmd, here, keys_of};
    use crate::prefs::Page;
    use crate::{drawn, settings_window::SETTINGS};

    #[core::prelude::v1::test]
    fn some_keys_are_refused() {
        let no = |k: &'static str| refused(&Keystroke::parse(k).unwrap()).is_some();
        for k in [
            "a",
            "shift-a",
            "7",
            "space",
            "-",
            "home",
            "enter",
            "ctrl-enter",
            "escape",
            "tab",
            "ctrl-tab",
            "alt-up",
            "ctrl-c",
            "ctrl-shift-c",
            "ctrl-v",
            "ctrl-shift-v",
            "ctrl-x",
            "ctrl-z",
            "ctrl-shift-z",
            "ctrl-a",
            "cmd-c",
            "ctrl-alt-q->@",
        ] {
            assert!(no(k), "{k}");
        }
        for k in [
            "f8",
            "shift-f3",
            "ctrl-t",
            "ctrl-alt-d",
            "alt-n",
            "ctrl-shift-x",
            "ctrl-/",
        ] {
            assert!(!no(k), "{k}");
        }
    }

    #[gpui_kit::test]
    fn pressing_keys_changes_a_shortcut_everywhere(cx: &mut TestAppContext) {
        let (app, cx) = drawn::main_window(cx);
        app.update(cx, |app, cx| app.open_settings(Page::Keybindings, cx));
        cx.run_until_parked();
        let window = cx.update(|_, cx| crate::windows::find(SETTINGS, cx).unwrap());
        let cx = &mut VisualTestContext::from_window(window, cx);
        app.update_in(cx, |app, window, cx| {
            let typing = app.keys.search.read(cx).focus_handle(cx);
            window.focus(&typing, cx);
            app.ask_keys(For::Cmd(Cmd::ToggleSidebar, Some(0)), cx);
        });
        let sidebar = |cx: &mut gpui_kit::VisualTestContext| {
            let keys = cx.update(|_, cx| keys_of(Cmd::ToggleSidebar, cx).to_vec());
            (keys, app.read_with(cx, |app, _| app.sidebar_shown))
        };
        // Refused, and neither typed nor run.
        cx.simulate_keystrokes("x ctrl-c");
        app.read_with(cx, |app, cx| {
            assert!(matches!(app.keys.edit, Some((_, Step::Press(Some(_))))));
            assert_eq!(app.keys.search.read(cx).value(), "");
        });
        cx.simulate_keystrokes("f8");
        assert_eq!(sidebar(cx), (vec!["f8".to_owned()], true));
        cx.simulate_keystrokes(&here("ctrl-b"));
        assert!(sidebar(cx).1, "the old key does nothing");
        cx.simulate_keystrokes("f8");
        assert!(!sidebar(cx).1, "the new one does");

        // Taken: it asks, and moves only on a yes.
        let ask = For::Cmd(Cmd::SideChat, None);
        app.update(cx, |app, cx| app.ask_keys(ask, cx));
        cx.simulate_keystrokes("f8");
        app.read_with(cx, |app, _| {
            let by = Cmd::ToggleSidebar;
            assert!(
                matches!(&app.keys.edit, Some((_, Step::Taken(k, b))) if k == "f8" && *b == by)
            );
        });
        cx.simulate_keystrokes("escape");
        assert_eq!(sidebar(cx).0, ["f8"]);
        assert!(cx.update(|_, cx| crate::windows::find(SETTINGS, cx).is_some()));
        app.update(cx, |app, cx| {
            app.use_keys(Cmd::SideChat, None, "f8".into(), cx);
            assert_eq!(
                keys_of(Cmd::SideChat, cx),
                [here("ctrl-shift-b"), "f8".into()]
            );
        });
        assert!(sidebar(cx).0.is_empty());

        // Backspace takes one away, and a press while searching only looks.
        let ask = For::Cmd(Cmd::SideChat, Some(0));
        app.update(cx, |app, cx| app.ask_keys(ask, cx));
        cx.simulate_keystrokes("backspace");
        app.update(cx, |app, cx| {
            assert_eq!(keys_of(Cmd::SideChat, cx), ["f8"]);
            app.ask_keys(For::Search, cx);
        });
        cx.simulate_keystrokes(&here("ctrl-n"));
        app.read_with(cx, |app, cx| {
            assert_eq!(
                app.keys.search.read(cx).value(),
                keymap::label(&here("ctrl-n"))
            );
            assert!(app.draft.is_none() && app.keys.edit.is_none());
        });
    }

    /// Settings is a window of its own: the user may type in the other one meanwhile.
    #[gpui_kit::test]
    fn keys_are_recorded_only_while_settings_is_in_front(cx: &mut TestAppContext) {
        let (app, cx) = drawn::main_window(cx);
        app.update(cx, |app, cx| app.open_settings(Page::Keybindings, cx));
        cx.run_until_parked();
        let window = cx.update(|_, cx| crate::windows::find(SETTINGS, cx));
        let window = window.expect("a window of its own");
        let ask = |cx: &mut VisualTestContext| {
            app.update(cx, |app, cx| {
                app.ask_keys(For::Cmd(Cmd::ToggleSidebar, Some(0)), cx)
            });
            cx.run_until_parked();
        };
        let keys = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| keys_of(Cmd::ToggleSidebar, cx).to_vec())
        };
        ask(cx);
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        assert!(app.read_with(cx, |app, _| app.keys.edit.is_none()));
        ask(cx);
        cx.simulate_keystrokes("f8");
        assert_eq!(keys(cx), [here("ctrl-b")], "pressed in the main window");

        let mut there = VisualTestContext::from_window(window, cx);
        there.update(|window, _| window.activate_window());
        cx.run_until_parked();
        ask(cx);
        there.simulate_keystrokes("f8");
        assert_eq!(keys(cx), ["f8"]);
    }
}
