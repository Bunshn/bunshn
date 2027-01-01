//! Signing in to git hosts, from a computer's page in Settings or from the pull request dialog.
//! Written for people who do not know what a token or a scope is: one "Sign in" button, the
//! host's page opened for them, and the token route as numbered steps.

use std::time::Duration;

use bunshn_protocol::{DeviceCode, Forge, ForgeKind, Request, Response, Secret};
use gpui_kit::component::{
    Disableable as _, Sizable as _, Size, WindowExt as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputState},
    notification::Notification,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::env::{self, EnvId};
use crate::git::wait_for_reply;
use crate::net::Reply;
use crate::sidebar::icon;
use crate::theme::{self, palette};

/// The name people know a host by.
pub(crate) fn name(host: &str) -> &str {
    match host {
        "github.com" => "GitHub",
        "gitlab.com" => "GitLab",
        "bitbucket.org" => "Bitbucket",
        other => other,
    }
}

fn origin(host: &str) -> String {
    if host.contains("://") {
        host.to_owned()
    } else {
        format!("https://{host}")
    }
}

/// The host's page for making a token, filled in where the host allows it.
fn token_page(kind: ForgeKind, host: &str) -> String {
    let base = origin(host);
    match kind {
        ForgeKind::GitHub => format!("{base}/settings/tokens/new?scopes=repo&description=Bunshn"),
        ForgeKind::GitLab => {
            format!("{base}/-/user_settings/personal_access_tokens?name=Bunshn&scopes=api")
        }
        ForgeKind::Bitbucket => {
            "https://id.atlassian.com/manage-profile/security/api-tokens".to_owned()
        }
        ForgeKind::BitbucketServer => format!("{base}/account"),
    }
}

/// What to do on that page.
fn token_step(kind: ForgeKind) -> &'static str {
    match kind {
        ForgeKind::GitHub => "Press Generate token at the bottom of that page",
        ForgeKind::GitLab => "Press Create token there",
        ForgeKind::Bitbucket => {
            "Create an API token with scopes for Bitbucket, and tick pull requests: write"
        }
        ForgeKind::BitbucketServer => {
            "Choose HTTP access tokens and create one that can write to repositories"
        }
    }
}

impl BunshnApp {
    /// Sign the computer `env` in to a host.
    pub(crate) fn open_forge_sign_in(
        &mut self,
        env: EnvId,
        forge: Forge,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(kind) = forge.kind else {
            let text = format!(
                "Bunshn does not recognise {}: it works with GitHub, GitLab and Bitbucket",
                forge.host
            );
            window.push_notification(Notification::error(text), cx);
            return;
        };
        let app = cx.entity().downgrade();
        let mut title = format!("Sign in to {}", name(&forge.host));
        // The token goes there, and the thread that is open does not have to be on it.
        if self.envs.len() > 1
            && let Some(e) = self.env(&env)
        {
            let machine = if env == env::LOCAL {
                "this computer"
            } else {
                &e.cfg.name
            };
            title = format!("{title} on {machine}");
        }
        let view = cx.new(|cx| SignInView {
            app,
            env,
            // Without a sign-in app for the host, the token steps are the only way.
            mode: if forge.code_sign_in {
                Mode::Intro
            } else {
                Mode::Token
            },
            host: forge.host,
            kind,
            user: cx.new(|cx| InputState::new(window, cx).placeholder("Atlassian account email")),
            token: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("Token")
            }),
            busy: false,
            error: None,
            poll: None,
        });
        window.open_dialog(cx, move |d, _, _| {
            let enter = view.clone();
            d.title(title.clone())
                .w(px(440.))
                .on_ok(move |_, window, cx| {
                    enter.update(cx, |v, cx| v.submit(window, cx));
                    false
                })
                .child(view.clone())
        });
    }

    /// Sign in to `host` for the open thread, from outside settings: ask its server first.
    pub(crate) fn forge_sign_in_host(
        &mut self,
        host: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let env = self.current_env().cfg.id.clone();
        let done = {
            let env = env.clone();
            move |app: &mut Self, reply, window: &mut Window, cx: &mut Context<Self>| {
                let Some(Ok(Response::Forges(all))) = reply else {
                    return;
                };
                app.set_forges(&env, all.clone(), cx);
                if let Some(forge) = all.into_iter().find(|f| f.host == host) {
                    app.open_forge_sign_in(env, forge, window, cx);
                }
            }
        };
        self.request_to(&env, Request::ListForges, window, cx, done);
    }
}

enum Mode {
    /// What Bunshn will do, before the browser opens.
    Intro,
    /// The browser is open; the user enters this code there.
    Code(DeviceCode),
    /// The token route, as steps.
    Token,
}

struct SignInView {
    app: WeakEntity<BunshnApp>,
    /// The computer that is signed in.
    env: EnvId,
    host: String,
    kind: ForgeKind,
    mode: Mode,
    user: Entity<InputState>,
    token: Entity<InputState>,
    busy: bool,
    error: Option<String>,
    /// Asks the server whether the code was entered; ends with the dialog.
    poll: Option<Task<()>>,
}

impl SignInView {
    fn ask(&self, req: Request, cx: &App) -> Option<async_channel::Receiver<Reply>> {
        let send = |a: &BunshnApp, _: &App| a.env(&self.env)?.dispatch(req);
        self.app.read_with(cx, send).ok().flatten()
    }

    /// The server says we are signed in: tell the app and close.
    fn done(&mut self, all: Vec<Forge>, window: &mut Window, cx: &mut Context<Self>) {
        let env = self.env.clone();
        self.app
            .update(cx, |a, cx| a.set_forges(&env, all, cx))
            .ok();
        let text = format!("Signed in to {}", name(&self.host));
        window.push_notification(Notification::success(text), cx);
        window.close_dialog(cx);
    }

    fn open_code_page(code: &DeviceCode, cx: &mut App) {
        cx.write_to_clipboard(ClipboardItem::new_string(code.user_code.clone()));
        crate::linked_image::open_web(&code.verification_uri, cx);
    }

    /// Get a code, open the host's page with the code on the clipboard, and wait.
    fn start_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let req = Request::ForgeSignIn {
            host: self.host.clone(),
        };
        let Some(rx) = self.ask(req, cx) else {
            return;
        };
        self.busy = true;
        self.error = None;
        cx.notify();
        wait_for_reply(rx, window, cx, |v, reply, window, cx| {
            v.busy = false;
            match reply {
                Some(Ok(Response::DeviceCode(code))) => {
                    Self::open_code_page(&code, cx);
                    v.wait_for_code(&code, window, cx);
                    v.mode = Mode::Code(code);
                }
                Some(Err(e)) => v.error = Some(e),
                _ => {}
            }
            cx.notify();
        })
        .detach();
    }

    fn wait_for_code(&mut self, code: &DeviceCode, window: &mut Window, cx: &mut Context<Self>) {
        // One second over the host's minimum, so a poll is never early.
        let wait = Duration::from_secs(u64::from(code.interval) + 1);
        let host = self.host.clone();
        self.poll = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(wait).await;
                let req = Request::ForgeSignInPoll { host: host.clone() };
                let Some(rx) = this.read_with(cx, |v, cx| v.ask(req, cx)).ok().flatten() else {
                    return;
                };
                let reply = rx.recv().await.ok();
                let done = this.update_in(cx, |v, window, cx| match reply {
                    Some(Ok(Response::Forges(all))) => {
                        v.done(all, window, cx);
                        true
                    }
                    // Not entered yet.
                    Some(Ok(_)) => false,
                    Some(Err(e)) => {
                        v.error = Some(e);
                        v.mode = Mode::Intro;
                        cx.notify();
                        true
                    }
                    None => true,
                });
                if !matches!(done, Ok(false)) {
                    return;
                }
            }
        }));
    }

    /// Enter: the main button of the step.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.mode {
            _ if self.busy => {}
            Mode::Intro => self.start_code(window, cx),
            Mode::Token => self.submit_token(window, cx),
            Mode::Code(_) => {}
        }
    }

    fn submit_token(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = |s: &Entity<InputState>, cx: &App| s.read(cx).value().trim().to_owned();
        let user = Some(text(&self.user, cx)).filter(|u| !u.is_empty());
        let req = Request::ForgeSetToken {
            host: self.host.clone(),
            user: user.filter(|_| self.kind == ForgeKind::Bitbucket),
            token: Secret(text(&self.token, cx)),
        };
        let Some(rx) = self.ask(req, cx) else {
            return;
        };
        self.busy = true;
        self.error = None;
        cx.notify();
        wait_for_reply(rx, window, cx, |v, reply, window, cx| {
            v.busy = false;
            match reply {
                Some(Ok(Response::Forges(all))) => v.done(all, window, cx),
                Some(Err(e)) => v.error = Some(e),
                _ => {}
            }
            cx.notify();
        })
        .detach();
    }
}

impl Render for SignInView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = palette(cx);
        let busy = self.busy;
        let host_name = name(&self.host).to_owned();
        let body = match &self.mode {
            Mode::Intro => {
                let pulls = if self.kind == ForgeKind::GitLab {
                    "Open merge requests for you"
                } else {
                    "Open pull requests for you"
                };
                let can = |t: &'static str| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            icon("check")
                                .with_size(Size::Size(px(theme::glyph::SM)))
                                .text_color(pal.success_fg),
                        )
                        .child(t)
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(can(pulls))
                    .child(can("See whether they merged"))
                    .child(
                        div()
                            .mt(px(8.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                Button::new("forge-token-instead")
                                    .link()
                                    .small()
                                    .label("Use an access token instead")
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        v.mode = Mode::Token;
                                        v.error = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("forge-continue")
                                    .primary()
                                    .label("Continue in browser")
                                    .loading(busy)
                                    .disabled(busy)
                                    .on_click(
                                        cx.listener(|v, _, window, cx| v.start_code(window, cx)),
                                    ),
                            ),
                    )
            }
            Mode::Code(code) => {
                let again = code.clone();
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(px(theme::text::SM))
                            .text_color(pal.muted_fg)
                            .child(format!(
                                "Paste this code on the {host_name} page that opened, then approve"
                            )),
                    )
                    .child(
                        div()
                            .w_full()
                            .py(px(12.))
                            .flex()
                            .justify_center()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(pal.border)
                            .font_family(theme::mono())
                            .text_size(px(theme::glyph::XL))
                            .child(code.user_code.clone()),
                    )
                    .child(
                        Button::new("forge-open-again")
                            .small()
                            .label("Open the page again")
                            .on_click(move |_, _, cx| Self::open_code_page(&again, cx)),
                    )
            }
            Mode::Token => {
                let page = token_page(self.kind, &self.host);
                let step = |n: u8, what: AnyElement| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .w(px(14.))
                                .text_color(pal.muted_fg)
                                .child(format!("{n}.")),
                        )
                        .child(what)
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(step(
                        1,
                        Button::new("forge-token-page")
                            .small()
                            .label(format!("Open {host_name}'s token page"))
                            .on_click(move |_, _, cx| {
                                crate::linked_image::open_web(&page, cx);
                            })
                            .into_any_element(),
                    ))
                    .child(step(
                        2,
                        div()
                            .flex_1()
                            .child(token_step(self.kind))
                            .into_any_element(),
                    ))
                    .child(step(3, div().child("Paste it here").into_any_element()))
                    // Bitbucket Cloud's API tokens are sent with the account's email.
                    .when(self.kind == ForgeKind::Bitbucket, |d| {
                        d.child(Input::new(&self.user).disabled(busy))
                    })
                    .child(Input::new(&self.token).disabled(busy))
                    .child(
                        div().flex().justify_end().child(
                            Button::new("forge-ok")
                                .primary()
                                .label("Sign in")
                                .loading(busy)
                                .disabled(busy)
                                .on_click(
                                    cx.listener(|v, _, window, cx| v.submit_token(window, cx)),
                                ),
                        ),
                    )
            }
        };
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .text_size(px(theme::text::MD))
            .child(body)
            .when_some(self.error.clone(), |d, e| {
                d.child(
                    div()
                        .text_size(px(theme::text::SM))
                        .text_color(pal.error_fg)
                        .child(e),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{ForgeKind, name, token_page};

    #[test]
    fn token_pages_open_filled_in_on_the_right_host() {
        assert_eq!(
            token_page(ForgeKind::GitHub, "github.com"),
            "https://github.com/settings/tokens/new?scopes=repo&description=Bunshn"
        );
        assert!(
            token_page(ForgeKind::GitLab, "git.corp")
                .starts_with("https://git.corp/-/user_settings")
        );
        assert!(
            token_page(ForgeKind::BitbucketServer, "http://127.0.0.1:9").starts_with("http://")
        );
        assert_eq!(
            (name("gitlab.com"), name("git.corp")),
            ("GitLab", "git.corp")
        );
    }
}
