//! What Bunshn says by itself, and the first start. A notice of its own stands in one line above
//! the message box, where it covers nothing. Until there is a thread, the empty chat says which
//! agents are ready and which need the user to sign in.

use bunshn_protocol::{LimitState, Provider};
use gpui_kit::component::{
    Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::*;

use crate::env::{Env, Kind};
use crate::place::Before;
use crate::sidebar::icon;
use crate::theme::{self, glyph, palette, text};
use crate::{BunshnApp, View};

/// The notices that wait, besides the settings' own `say_moved`.
#[derive(Default)]
pub(crate) struct Lines {
    /// "As before" was pressed: what takes it back.
    back: Option<Before>,
    /// This start reset the look.
    pub look: bool,
    /// Agents share notes, and the user has not heard of it.
    pub memory: bool,
    /// The version that this start brought.
    pub updated: Option<String>,
    /// The first draft went to an agent that is ready. Once: after that the user's pick stands.
    picked: bool,
}

/// One at a time, the first of these that waits.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Line {
    MovedBack,
    Moved,
    Look,
    Memory,
    Updated(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Ready {
    /// Its server has not said yet whether it is signed in.
    Asking,
    Yes,
    SignIn,
    /// Installed, and it cannot be told whether anyone is signed in.
    Unsure,
}

/// The words that sign in to `p`, after its program.
fn sign_in_words(p: Provider) -> &'static [&'static str] {
    match p {
        Provider::ClaudeCode => &["auth", "login"],
        Provider::OpenCode => &["auth", "login"],
        Provider::Codex | Provider::Grok | Provider::Antigravity => &["login"],
    }
}

fn program(p: Provider) -> &'static str {
    match p {
        Provider::ClaudeCode => "claude",
        Provider::OpenCode => "opencode",
        Provider::Codex => "codex",
        Provider::Grok => "grok",
        Provider::Antigravity => "agy",
    }
}

fn ready(env: &Env, p: Provider) -> Ready {
    match env.reading(p).map(|r| &r.limits.state) {
        None => Ready::Asking,
        Some(LimitState::Unknown(why)) if why.is_empty() => Ready::Asking,
        Some(state) => match bunshn_client::choices::signed_in(p, state) {
            Some(true) => Ready::Yes,
            Some(false) => Ready::SignIn,
            None => Ready::Unsure,
        },
    }
}

/// A new console for `exe`, where its sign-in can be answered.
#[cfg(windows)]
#[allow(clippy::disallowed_methods)]
fn in_console(exe: &str, words: &[&str]) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt as _;
    use windows_sys::Win32::System::Threading::CREATE_NEW_CONSOLE;
    std::process::Command::new(exe)
        .args(words)
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()
        .map(drop)
}

impl BunshnApp {
    pub(crate) fn line(&self) -> Option<Line> {
        let l = &self.lines;
        if l.back.is_some() {
            Some(Line::MovedBack)
        } else if self.settings.say_moved {
            Some(Line::Moved)
        } else if l.look {
            Some(Line::Look)
        } else if l.memory {
            Some(Line::Memory)
        } else {
            l.updated.clone().map(Line::Updated)
        }
    }

    pub(crate) fn as_before(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut places = self.settings.places.clone();
        self.lines.back = Some(places.as_before());
        self.put_places(places, window, cx);
        // Open in the margin, it moves at once.
        if self.settings.side_open {
            self.show_side(window, cx);
        }
        self.settings.say_moved = false;
        self.save_settings();
        cx.notify();
    }

    fn undo_as_before(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(before) = self.lines.back.take() else {
            return;
        };
        let mut places = self.settings.places.clone();
        places.back_from(before);
        // The tools that came up with the chat's panel go again.
        if self.side.brought && !places.side_stays {
            self.side.brought = false;
            places.show_dock(false);
        }
        self.put_places(places, window, cx);
        self.save_settings();
        cx.notify();
    }

    /// The x of the line.
    pub(crate) fn close_line(&mut self, cx: &mut Context<Self>) {
        match self.line() {
            Some(Line::MovedBack) => self.lines.back = None,
            Some(Line::Moved) => {
                self.settings.say_moved = false;
                self.save_settings();
            }
            Some(Line::Look) => self.lines.look = false,
            Some(Line::Memory) => {
                self.lines.memory = false;
                self.settings.memory_told = true;
                self.save_settings();
            }
            Some(Line::Updated(_)) => self.lines.updated = None,
            None => {}
        }
        cx.notify();
    }

    /// One line above the message box.
    pub(crate) fn render_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let line = self.line()?;
        let pal = palette(cx);
        let act = |id: &'static str, label: &'static str| {
            Button::new(id)
                .debug_selector(move || id.into())
                .label(label)
                .ghost()
                .xsmall()
                .flex_none()
                .text_color(pal.primary)
        };
        let (said, button) = match &line {
            Line::Moved => (
                "Things have moved in this version.".to_owned(),
                Some(
                    act("as-before", "As before")
                        .tooltip("The Terminal under the chat again, and the chat's panel among the tools")
                        .on_click(cx.listener(|app, _, window, cx| app.as_before(window, cx))),
                ),
            ),
            Line::MovedBack => (
                "The Terminal is under the chat again, the chat's panel among the tools.".to_owned(),
                Some(
                    act("undo-as-before", "Undo")
                        .on_click(cx.listener(|app, _, window, cx| app.undo_as_before(window, cx))),
                ),
            ),
            Line::Look => (
                "Bunshn has a new look: palette, sidebar grouping and density are the new \
                 defaults."
                    .to_owned(),
                Some(act("line-appearance", "Appearance").on_click(cx.listener(
                    |app, _, _, cx| {
                        app.close_line(cx);
                        app.open_settings(crate::prefs::Page::Appearance, cx);
                    },
                ))),
            ),
            Line::Memory => (
                "Agents now share notes. Claude\u{2019}s own memory is off in Bunshn.".to_owned(),
                Some(
                    act("memory-told", "Open Memory").on_click(cx.listener(|app, _, _, cx| {
                        app.close_line(cx);
                        app.open_memory(None, cx);
                    })),
                ),
            ),
            Line::Updated(version) => (
                format!("Updated to {version}"),
                Some(
                    act("whats-new", "What's new").on_click(cx.listener(|app, _, _, cx| {
                        app.close_line(cx);
                        app.open_whats_new(cx);
                    })),
                ),
            ),
        };
        Some(
            div()
                .id("notice-line")
                .debug_selector(|| "notice-line".into())
                .flex()
                .items_center()
                .gap(px(8.))
                .mb(px(6.))
                .pl_3()
                .pr_1()
                .py(px(4.))
                .min_h(px(32.))
                .rounded(px(10.))
                .border_1()
                .border_color(pal.border)
                .text_size(px(text::MD))
                .text_color(pal.muted_fg)
                .child(
                    icon("info")
                        .with_size(gpui_kit::component::Size::Size(px(glyph::MD)))
                        .text_color(pal.muted_fg),
                )
                .child(div().flex_1().min_w_0().child(said))
                .children(button)
                .child(
                    Button::new("close-line")
                        .debug_selector(|| "close-line".into())
                        .icon(icon("x"))
                        .ghost()
                        .xsmall()
                        .flex_none()
                        .tooltip("Close")
                        .on_click(cx.listener(|app, _, _, cx| app.close_line(cx))),
                )
                .into_any_element(),
        )
    }

    // ---- the first start -------------------------------------------------------------------

    /// Nothing has been written yet, and the message box of a new thread is open.
    pub(crate) fn first_start(&self) -> bool {
        self.threads.is_empty() && self.draft.as_ref().is_some_and(|d| d.child.is_none())
    }

    /// The first start has no project to wait for: a new thread of "No project" on this computer.
    pub(crate) fn open_first_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // With another computer set up, the user is not new: its threads may still be coming.
        if self.envs.len() > 1
            || self.selected.is_some()
            || self.draft.is_some()
            || self.view != View::Chat
        {
            return;
        }
        let local = self.envs[0].cfg.id.clone();
        let project = self.projects_on(&local).first().map(|p| p.id.clone());
        if let Some(p) = project {
            self.start_draft(p, window, cx);
            self.ready_look(false, cx);
        }
    }

    /// The installed agents that the user has switched on, on the draft's computer.
    pub(crate) fn agents(&self) -> Option<Vec<(&'static str, Provider, Ready)>> {
        let env = self.env_of_project(&self.draft.as_ref()?.project_id);
        env.harnesses.as_ref()?;
        let agents = self.enabled_providers(None).into_iter();
        let agents = agents.filter(|(_, p)| env.has(*p) == Some(true));
        Some(agents.map(|(name, p)| (name, p, ready(env, p))).collect())
    }

    /// Ask what is not known. `again`: also who was signed out, who may be in by now.
    pub(crate) fn ready_look(&mut self, again: bool, cx: &mut Context<Self>) {
        if !self.first_start() {
            return;
        }
        let Some(draft) = &self.draft else {
            return;
        };
        let env = self.env_of_project(&draft.project_id).cfg.id.clone();
        for (_, p, state) in self.agents().unwrap_or_default() {
            let again = again && state == Ready::SignIn;
            self.limits_ask(&env, p, again, true, cx);
        }
    }

    /// The first draft is not to start on an agent that cannot answer, if another one can.
    pub(crate) fn pick_ready(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.lines.picked || !self.first_start() {
            return;
        }
        let (Some(draft), Some(agents)) = (&self.draft, self.agents()) else {
            return;
        };
        if agents.iter().any(|a| a.2 == Ready::Asking) {
            return;
        }
        let usable = |p| agents.iter().any(|a| a.1 == p && a.2 == Ready::Yes);
        let Some(&(_, to, _)) = agents.iter().find(|a| a.2 == Ready::Yes) else {
            return;
        };
        self.lines.picked = true;
        if usable(draft.provider) {
            return;
        }
        // The next new thread starts on it too.
        self.last_provider = to;
        let runs = self.user_runs(to);
        if let Some(d) = &mut self.draft {
            (d.provider, d.model) = (runs.provider, runs.model);
            (d.effort, d.extra) = (runs.effort, runs.extra);
        }
        self.sync_selects(window, cx);
        cx.notify();
    }

    fn sign_in(&mut self, p: Provider, cx: &mut Context<Self>) {
        let words = sign_in_words(p);
        #[cfg(windows)]
        if let Some(env) = self
            .draft
            .as_ref()
            .map(|d| self.env_of_project(&d.project_id))
            && env.cfg.kind == Kind::Local
            && let Some(h) = env.harnesses.iter().flatten().find(|h| h.provider == p)
            && std::path::Path::new(&h.path).is_absolute()
            && in_console(&h.path, words).is_ok()
        {
            return;
        }
        let command = format!("{} {}", program(p), words.join(" "));
        cx.write_to_clipboard(ClipboardItem::new_string(command));
    }

    /// Under "Start with a message": who is ready, and who needs what.
    pub(crate) fn render_agents(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pal = palette(cx);
        let agents = self.agents()?;
        let draft = self.draft.as_ref()?;
        let local = self.env_of_project(&draft.project_id).cfg.kind == Kind::Local;
        let row = || {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_center()
                .gap_x(px(16.))
                .gap_y(px(6.))
                .text_size(px(theme::text::MD))
        };
        if agents.is_empty() {
            let env = self.env_of_project(&draft.project_id).cfg.id.clone();
            return Some(
                row()
                    .debug_selector(|| "no-agent".into())
                    .child("No agent found. Install Claude Code, Codex, OpenCode or Grok.")
                    .child(
                        Button::new("agents-again")
                            .label("Check again")
                            .xsmall()
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.fetch_harnesses(env.clone(), window, cx);
                            })),
                    )
                    .into_any_element(),
            );
        }
        let each = agents.into_iter().map(|(name, p, state)| {
            let one = div().flex().items_center().gap(px(6.));
            let named = |mark: &str, colour| {
                let mark = icon(mark)
                    .with_size(gpui_kit::component::Size::Size(px(glyph::MD)))
                    .text_color(colour);
                (mark, name)
            };
            match state {
                Ready::Unsure => {
                    let (mark, name) = named("circle", pal.muted_fg);
                    one.text_color(pal.foreground).child(mark).child(name)
                }
                Ready::Asking => {
                    let (mark, name) = named("circle", pal.muted_fg);
                    one.child(mark).child(name)
                }
                Ready::Yes => {
                    let (mark, name) = named("circle-check", pal.success_fg);
                    one.debug_selector(move || format!("ready-{}", program(p)))
                        .text_color(pal.foreground)
                        .child(mark)
                        .child(name)
                }
                Ready::SignIn => {
                    let command = format!("{} {}", program(p), sign_in_words(p).join(" "));
                    let here = local && cfg!(windows);
                    let (label, tip) = match here {
                        true => ("Sign in", format!("Opens a window with `{command}`")),
                        false => ("Copy sign-in command", command),
                    };
                    one.child(format!("{name} is signed out")).child(
                        Button::new(SharedString::from(format!("sign-in-{}", program(p))))
                            .debug_selector(move || format!("sign-in-{}", program(p)))
                            .label(label)
                            .xsmall()
                            .tooltip(tip)
                            .on_click(cx.listener(move |app, _, _, cx| app.sign_in(p, cx))),
                    )
                }
            }
        });
        Some(row().children(each).into_any_element())
    }

    /// The empty chat of the first start.
    pub(crate) fn render_first_start(&self, cx: &mut Context<Self>) -> AnyElement {
        let pal = palette(cx);
        let connected = self.envs.iter().any(|e| e.connected());
        div()
            .debug_selector(|| "first-start".into())
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(14.))
            .px(px(16.))
            .text_color(pal.muted_fg)
            .child(
                div()
                    .text_size(px(theme::text::XL))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.foreground)
                    .child("Start with a message"),
            )
            .children(self.render_agents(cx))
            .child(
                Button::new("first-project")
                    .icon(icon("folder-plus"))
                    .label("Add a project")
                    .ghost()
                    .small()
                    .disabled(!connected)
                    .on_click(cx.listener(|app, _, window, cx| {
                        app.add_env = app.envs[0].cfg.id.clone();
                        app.open_add_project(window, cx);
                    })),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{AccountLimits, HarnessInfo, Request};
    use gpui_kit::TestAppContext;

    use super::{BunshnApp, Context, LimitState, Provider, Ready};
    use crate::drawn::{app, project};

    #[gpui_kit::test]
    fn the_first_start_is_a_message_box_that_names_who_is_ready(cx: &mut TestAppContext) {
        let (app, cx) = app(cx);
        let (cmds, asked) = async_channel::unbounded();
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.envs[0].cmds = cmds;
            app.limits.front = true;
            app.put_project(env.clone(), project("none", ""));
            app.envs[0].harnesses = Some(
                [Provider::ClaudeCode, Provider::Codex]
                    .map(|provider| HarnessInfo {
                        provider,
                        path: "x".into(),
                        version: Some("1".into()),
                    })
                    .into(),
            );
            app.open_first_draft(window, cx);
            assert!(app.first_start());
            assert_eq!(app.draft.as_ref().unwrap().project_id.0, "none");
        });
        let mut plans = Vec::new();
        while let Ok(c) = asked.try_recv() {
            if let Request::PlanLimits { provider, .. } = c.req {
                plans.push(provider);
            }
        }
        assert_eq!(plans, [Provider::ClaudeCode, Provider::Codex]);

        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            let read = |app: &mut BunshnApp, provider, state, cx: &mut Context<BunshnApp>| {
                let limits = AccountLimits {
                    provider,
                    plan: None,
                    state,
                    read_at: 1,
                    now: 1,
                    account: None,
                };
                app.limits_got(&env, limits, cx);
            };
            let out = LimitState::Unknown("Claude Code is not signed in.".into());
            read(app, Provider::ClaudeCode, out, cx);
            read(app, Provider::Codex, LimitState::None, cx);
            let states: Vec<_> = app.agents().unwrap().iter().map(|a| a.2).collect();
            assert_eq!(states, [Ready::SignIn, Ready::Yes]);
            // The draft was on the one that cannot answer.
            app.pick_ready(window, cx);
            assert_eq!(app.draft.as_ref().unwrap().provider, Provider::Codex);
            // And so does the next one.
            assert_eq!(app.last_provider, Provider::Codex);
        });
    }
}
