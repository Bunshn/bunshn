//! How each computer is shown: an icon in a colour, beside its threads. Its own server keeps the
//! choice (`bunshn_client::look`), so all of the user's clients show the same; the last that was
//! heard is saved here, for while it is off.

use bunshn_client::look::{COLOURS, ICONS, Look, looks};
use bunshn_protocol::{ComputerLook, LOOK_NAME_MAX, ProjectId, Request};
use gpui_kit::component::{
    Disableable as _, Selectable as _, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::BunshnApp;
use crate::env::{Env, EnvId, Kind};
use crate::prefs::row;
use crate::sidebar::icon;
use crate::theme::{self, Palette, computer_tone};

/// The rows of a computer's page.
pub(crate) const ROWS: [&str; 2] = ["Icon", "Colour"];

/// A SHA-256 in hex.
const SEED_MAX: usize = 64;

/// What a computer's server said of it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Told {
    pub look: ComputerLook,
    /// Decides the default.
    pub seed: String,
}

/// The computer of a row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Host {
    pub name: SharedString,
    pub there: bool,
    pub look: Look,
}

/// Its icon, which says the name when pointed at or read out.
pub(crate) fn host_icon(id: impl Into<ElementId>, host: &Host, cx: &App) -> Stateful<Div> {
    let label = match host.there {
        true => host.name.to_string(),
        false => format!("{}, not connected", host.name),
    };
    div()
        .id(id)
        .flex_none()
        .role(Role::Image)
        .aria_label(label.clone())
        .tooltip(crate::panel::tip(label))
        .when(!host.there, |d| d.opacity(0.5))
        .child(look_icon(host.look, theme::glyph::MD, cx))
}

pub(crate) fn look_icon(look: Look, size: f32, cx: &App) -> gpui_kit::component::Icon {
    use gpui_kit::component::ActiveTheme as _;
    icon(look.icon)
        .with_size(Size::Size(px(size)))
        .text_color(computer_tone(look.colour, cx.theme().is_dark()))
}

impl BunshnApp {
    /// Every computer as it is shown, in the order of `envs`.
    pub(crate) fn hosts(&self) -> Vec<Host> {
        let none = ComputerLook::default();
        let told = |e: &Env| self.settings.looks.get(&e.cfg.id);
        let list: Vec<(&ComputerLook, &str)> = (self.envs.iter())
            .map(|e| match (told(e), &e.cfg.kind) {
                (Some(t), _) => (&t.look, t.seed.as_str()),
                // Not heard of yet: a paired one is known by the same fingerprint.
                (None, Kind::Quic { cert_sha256, .. }) => (&none, cert_sha256.as_str()),
                (None, _) => (&none, e.cfg.id.as_str()),
            })
            .collect();
        let looks = looks(&list).into_iter().zip(&self.envs);
        looks
            .map(|(look, e)| Host {
                name: e.cfg.name.clone().into(),
                there: e.connected(),
                look,
            })
            .collect()
    }

    pub(crate) fn host(&self, env: &str) -> Option<Host> {
        let at = self.envs.iter().position(|e| e.cfg.id == env)?;
        self.hosts().into_iter().nth(at)
    }

    /// The computer of a project's threads.
    pub(crate) fn host_of_project(&self, p: &ProjectId) -> Option<Host> {
        self.host(&self.env_of_project(p).cfg.id)
    }

    pub(crate) fn hear_look(&mut self, env: EnvId, told: Told, cx: &mut Context<Self>) {
        self.look_servers.insert(env.clone());
        // It is saved here, and comes from another computer.
        let names = [&told.look.icon, &told.look.colour];
        let long = names
            .iter()
            .any(|n| n.as_ref().is_some_and(|n| n.len() > LOOK_NAME_MAX));
        if long || told.seed.len() > SEED_MAX {
            return;
        }
        if self.settings.looks.get(&env) != Some(&told) {
            self.settings.looks.insert(env, told);
            self.write_settings();
        }
        cx.notify();
    }

    /// Settings: its icon and its colour. Both are for a server that is there and keeps them.
    pub(crate) fn look_rows(
        &self,
        env: &EnvId,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let hosts = self.hosts();
        let Some(at) = self.envs.iter().position(|e| &e.cfg.id == env) else {
            return Vec::new();
        };
        let now = hosts[at].look;
        let live = self.envs[at].connected();
        let can = live && self.look_servers.contains(env);
        let dark = {
            use gpui_kit::component::ActiveTheme as _;
            cx.theme().is_dark()
        };
        // Only the one that is pressed: the other may have changed meanwhile.
        let set = |change: ComputerLook| {
            let env = env.clone();
            cx.listener(move |app, _: &ClickEvent, _, cx| app.set_look(&env, change.clone(), cx))
        };
        // A disabled button does not show that it is the one selected.
        let held = |on: bool, button: Button| {
            let mark = on && !can;
            div()
                .rounded(px(6.))
                .when(mark, |d| d.bg(pal.accent))
                .child(button)
        };
        let icons = ICONS.iter().enumerate().map(|(i, name)| {
            // With the same icon, only the colour would tell two computers apart.
            let other = (hosts.iter().enumerate()).find(|(n, h)| *n != at && h.look.icon == *name);
            let tip = match other {
                Some((_, h)) => format!("{} has it", h.name),
                None => name.trim_end_matches("-2").replace('-', " "),
            };
            let shown = Look { icon: name, ..now };
            let taken = other.is_some();
            let button = Button::new(("look-icon", i))
                .icon(look_icon(shown, theme::glyph::MD, cx))
                .ghost()
                .small()
                .selected(now.icon == *name)
                .disabled(!can || taken)
                .tooltip(tip)
                .on_click(set(ComputerLook {
                    icon: Some((*name).to_owned()),
                    colour: None,
                }));
            held(now.icon == *name, button).when(taken, |d| d.opacity(0.3))
        });
        let colours = COLOURS.iter().enumerate().map(|(i, name)| {
            let dot = div()
                .size(px(theme::glyph::MD))
                .rounded_full()
                .bg(computer_tone(name, dark));
            let button = Button::new(("look-colour", i))
                .child(dot)
                .ghost()
                .small()
                .selected(now.colour == *name)
                .disabled(!can)
                .tooltip(*name)
                .on_click(set(ComputerLook {
                    icon: None,
                    colour: Some((*name).to_owned()),
                }));
            held(now.colour == *name, button)
        });
        let line = || {
            div()
                .flex()
                .flex_wrap()
                .gap(px(2.))
                .when(!can, |d| d.opacity(0.5))
        };
        let old = (live && !can).then_some("Update its server to change this");
        vec![
            row(pal, ROWS[0], old, line().children(icons)),
            row(pal, ROWS[1], None, line().children(colours)),
        ]
    }

    /// The server tells every client, this one too, what it then is.
    fn set_look(&mut self, env: &EnvId, change: ComputerLook, cx: &mut Context<Self>) {
        // An older server would end the connection.
        if !self.look_servers.contains(env) {
            return;
        }
        let rx = (self.env(env)).and_then(|e| e.dispatch(Request::SetComputerLook(change)));
        let Some(rx) = rx else { return };
        cx.spawn(async move |this, cx| {
            let reply = rx.recv().await.ok();
            this.update(cx, |app, cx| app.on_reply(reply, cx)).ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{ComputerLook, Request, ThreadId};
    use gpui_kit::TestAppContext;

    use super::Told;
    use crate::drawn;
    use crate::env::{EnvConfig, Kind, LOCAL};
    use crate::net::Status;

    /// Only a server that said how its computer is shown is asked to change it, and only what was
    /// pressed. What was heard holds while the computer is off.
    #[gpui_kit::test]
    fn a_choice_goes_to_the_server_that_keeps_it(cx: &mut TestAppContext) {
        let (app, cx) = drawn::main_window(cx);
        let (cmds, asked) = async_channel::unbounded();
        let cloud = ComputerLook {
            icon: Some("cloud".into()),
            colour: None,
        };
        let told = |colour: &str| Told {
            look: ComputerLook {
                icon: None,
                colour: Some(colour.into()),
            },
            seed: "ab".into(),
        };
        app.update(cx, |app, cx| {
            app.envs[0].cmds = cmds;
            app.envs[0].status = Status::Connected;
            app.settings.looks.insert(LOCAL.into(), told("blue"));
            app.set_look(&LOCAL.to_owned(), cloud.clone(), cx);
            assert!(asked.is_empty(), "an older server cannot read it");
            app.hear_look(LOCAL.into(), told("red"), cx);
            app.hear_look(LOCAL.into(), told(&"x".repeat(1000)), cx);
            app.set_look(&LOCAL.to_owned(), cloud.clone(), cx);
            app.envs[0].status = Status::Disconnected("gone".into());
            let host = app.host(LOCAL).unwrap();
            assert_eq!((host.there, host.look.colour), (false, "red"));
        });
        let asked = asked.try_recv().unwrap().req;
        assert_eq!(asked, Request::SetComputerLook(cloud));
    }

    /// The open thread's header names its computer; with none open there is nothing to name.
    #[gpui_kit::test]
    fn the_header_has_the_computer_of_the_open_thread(cx: &mut TestAppContext) {
        let (app, cx) = drawn::app(cx);
        let mut shown = |open: bool| {
            app.update(cx, |app, cx| {
                if app.envs.len() == 1 {
                    let kind = Kind::Ssh {
                        host: "tower".into(),
                        command: String::new(),
                    };
                    let cfg = EnvConfig {
                        id: "tower".into(),
                        name: "Tower".into(),
                        kind,
                    };
                    let env = crate::start_env(cfg, &app.data_dir, &app.net_tx, cx);
                    app.envs.push(env);
                    app.put_project("tower".into(), drawn::project("p", "main"));
                    app.threads = vec![drawn::working(1)].into();
                }
                app.selected = open.then(|| ThreadId("t1".into()));
                assert_eq!(app.current_env().cfg.id == "tower", open);
                cx.notify();
            });
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.debug_bounds("header-host").is_some()
        };
        assert!(shown(true));
        assert!(!shown(false));
    }
}
