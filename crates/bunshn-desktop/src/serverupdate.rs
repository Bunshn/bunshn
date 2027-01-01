//! Updating another computer's server from a computer's page in Settings: asking it, asking again
//! while it is at it, and the line with its buttons. What it says is
//! `bunshn_client::server_update`; the server's side is `bunshn-server`'s `update.rs`.

use bunshn_client::server_update::{Act, Agreed, Choice, Known, again, agreed, heard, view};
use bunshn_protocol::UpdateAsk;
use gpui_kit::component::{
    Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::*;

use crate::BunshnApp;
use crate::env::{EnvId, LOCAL};
use crate::theme::Palette;
use crate::windows::UpdateAt as _;

/// A server's updates, while the window knows of them.
#[derive(Default)]
pub(crate) struct Remote {
    /// `None` until it has answered.
    pub(crate) known: Option<Known>,
    /// Asking it, and asking again. Dropping it ends that.
    pub(crate) task: Option<Task<()>>,
}

impl BunshnApp {
    /// Ask every other computer what there is: the page of Settings that shows it opened.
    pub(crate) fn look_at_servers(&mut self, cx: &mut Context<Self>) {
        // A window that is connected to nothing (tests) asks nothing.
        if self.net_tx.is_closed() {
            return;
        }
        let remote = self.envs.iter().filter(|e| e.cfg.id != LOCAL);
        let ids: Vec<EnvId> = remote.map(|e| e.cfg.id.clone()).collect();
        for id in ids {
            // One that is at it is being asked already.
            let busy = self
                .server_updates
                .get(&id)
                .is_some_and(|r| r.known.as_ref().and_then(again).is_some());
            if !busy {
                self.ask_server_update(id, UpdateAsk::Look, cx);
            }
        }
    }

    fn ask_server_update(&mut self, id: EnvId, ask: UpdateAsk, cx: &mut Context<Self>) {
        let data_dir = self.data_dir.clone();
        let env = id.clone();
        let task = cx.spawn(async move |this, cx| {
            let mut ask = ask;
            let mut missed = 0;
            let mut wait = None;
            loop {
                if let Some(wait) = wait {
                    cx.background_executor().timer(wait).await;
                }
                // The token is swapped while in use: the newest each time.
                let Ok(Some(kind)) =
                    this.read_with(cx, |app, _| app.env(&env).map(|e| e.cfg.kind.clone()))
                else {
                    return;
                };
                let known = crate::net::ask_update(&kind, &data_dir, ask).await;
                let Ok(next) = this.update(cx, |app, cx| {
                    let remote = app.server_updates.get_mut(&env)?;
                    cx.notify();
                    heard(&mut remote.known, known, &mut missed)
                }) else {
                    return;
                };
                let Some(next) = next else { return };
                wait = Some(next);
                ask = UpdateAsk::Look;
            }
        });
        let remote = self.server_updates.entry(id).or_default();
        remote.task = Some(task);
    }

    fn choose_server_update(
        &mut self,
        id: EnvId,
        choice: Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ask = match choice.act {
            Act::Open(url) => return cx.open_url(&url),
            Act::Ask(ask) => ask,
        };
        if choice.confirm.is_none() {
            return self.ask_server_update(id, ask, cx);
        }
        self.confirm_server_update(id, choice, ask, window, cx);
    }

    fn confirm_server_update(
        &mut self,
        id: EnvId,
        choice: Choice,
        ask: UpdateAsk,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let confirm = choice.confirm.clone().unwrap_or_default();
        let app = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (app, id) = (app.clone(), id.clone());
            alert
                .title(format!("{}?", choice.label))
                .description(confirm.clone())
                .confirm()
                .ok_text(choice.label)
                .cancel_text("Not now")
                .on_ok({
                    let choice = choice.clone();
                    move |_, window, cx| {
                        app.update(cx, |app, cx| match ask {
                            UpdateAsk::Now => {
                                app.update_now(id.clone(), choice.clone(), window, cx)
                            }
                            _ => app.ask_server_update(id.clone(), ask, cx),
                        });
                        true
                    }
                })
        });
    }

    /// Look again before "Update now": the user may have read the dialog for a while, and what
    /// it named is what they agreed to stop.
    fn update_now(
        &mut self,
        id: EnvId,
        shown: Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(kind) = self.env(&id).map(|e| e.cfg.kind.clone()) else {
            return;
        };
        let data_dir = self.data_dir.clone();
        cx.spawn_in(window, async move |this, cx| {
            let fresh = crate::net::ask_update(&kind, &data_dir, UpdateAsk::Look).await;
            let _ = this.update_at(cx, |app, window, cx| {
                match agreed(&shown, &fresh, "this app") {
                    Agreed::Go => app.ask_server_update(id, UpdateAsk::Now, cx),
                    Agreed::AskAgain(choice) => {
                        if let Some(remote) = app.server_updates.get_mut(&id) {
                            remote.known = Some(fresh);
                        }
                        app.confirm_server_update(id, choice, UpdateAsk::Now, window, cx);
                        cx.notify();
                    }
                    // Show how it stands now.
                    Agreed::Moot => app.ask_server_update(id, UpdateAsk::Look, cx),
                }
            });
        })
        .detach();
    }

    /// The line under a server in a computer's page in Settings, when there is something to say.
    pub(crate) fn server_update_line(
        &self,
        id: &str,
        row: usize,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let view = view(self.server_updates.get(id)?.known.as_ref()?, "this app")?;
        let buttons = view.choices.into_iter().enumerate().map(|(n, choice)| {
            let id = id.to_owned();
            let button = Button::new(("server-update", row * 4 + n)).label(choice.label);
            let button = if n == 0 { button } else { button.ghost() };
            button
                .xsmall()
                .on_click(cx.listener(move |app, _, window, cx| {
                    app.choose_server_update(id.clone(), choice.clone(), window, cx)
                }))
        });
        let line = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .text_size(px(crate::theme::text::SM))
            .child(div().min_w_0().text_color(pal.foreground).child(view.text))
            .children(buttons);
        Some(line.into_any_element())
    }
}
