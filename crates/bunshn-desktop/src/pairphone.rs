//! Settings > Environments > "Share this computer": let phones and other computers reach this
//! one's server, and pair them by QR code or its link. The code carries the address picked from
//! this machine's networks (Tailscale, Wi-Fi, Ethernet) plus the certificate and token.

use std::sync::Arc;

use bunshn_client::HostAddr;
use bunshn_protocol::{Request, Response};
use gpui_kit::component::{
    Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariant, ButtonVariants as _},
    notification::Notification,
    radio::{Radio, RadioGroup},
};
use gpui_kit::*;

use crate::BunshnApp;
use crate::theme::Palette;
use crate::windows::UpdateAt as _;

pub struct PairPhone {
    /// This machine's addresses, read when the settings page first shows them.
    addrs: Option<Vec<HostAddr>>,
    pick: usize,
    /// The link on show and its QR code. Hidden by default: it holds the token.
    shown: Option<(String, Arc<RenderImage>)>,
    /// "Allow other devices" as it was when Bunshn, and with it the server, started.
    began: bool,
    /// The local server's clients and paired devices, and when it was last asked.
    clients: Vec<bunshn_protocol::ClientInfo>,
    asked: Option<std::time::Instant>,
}

impl PairPhone {
    pub(crate) fn new(began: bool) -> Self {
        Self {
            addrs: None,
            pick: 0,
            shown: None,
            began,
            clients: Vec::new(),
            asked: None,
        }
    }
}

/// How often the list of paired devices is read while it is on screen.
const CLIENTS_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

/// `link` as a QR code picture: black on white with a border, a few pixels per module.
fn qr_image(link: &str) -> Option<Arc<RenderImage>> {
    const SCALE: usize = 6;
    const BORDER: usize = 4;
    let code = qrcode::QrCode::new(link).ok()?;
    let n = code.width();
    let side = (n + 2 * BORDER) * SCALE;
    // Black and white are the same in RGBA and GPUI's BGRA.
    let mut pixels = image::RgbaImage::from_pixel(side as u32, side as u32, image::Rgba([255; 4]));
    for (i, c) in code.to_colors().into_iter().enumerate() {
        if c == qrcode::Color::Dark {
            let (x, y) = ((i % n + BORDER) * SCALE, (i / n + BORDER) * SCALE);
            for (dx, dy) in (0..SCALE).flat_map(|dx| (0..SCALE).map(move |dy| (dx, dy))) {
                pixels.put_pixel(
                    (x + dx) as u32,
                    (y + dy) as u32,
                    image::Rgba([0, 0, 0, 255]),
                );
            }
        }
    }
    Some(Arc::new(RenderImage::new([image::Frame::new(pixels)])))
}

impl BunshnApp {
    /// "Allow other devices" was changed, and the running server predates that.
    pub(crate) fn pair_restart(&self) -> bool {
        self.settings.listen_public != self.pair_phone.began
    }

    /// Take the QR code off the screen and out of the GPU.
    pub(crate) fn hide_pair_code(&mut self, cx: &mut Context<Self>) {
        if let Some((_, image)) = self.pair_phone.shown.take() {
            crate::linked_image::free(image, cx);
        }
    }

    fn show_pair_code(&mut self, cx: &mut Context<Self>) {
        self.hide_pair_code(cx);
        let state = &self.pair_phone;
        let Some(host) = state.addrs.as_ref().and_then(|a| a.get(state.pick)) else {
            return;
        };
        // The code carries a pairing code, never the lasting token.
        let (Ok(mut p), Ok(code)) = (
            bunshn_client::load_pairing(&self.data_dir),
            bunshn_client::new_pair_code(&self.data_dir),
        ) else {
            return;
        };
        p.token = code.as_str().into();
        let port = p.addr.rsplit(':').next().unwrap_or("7878");
        let link = bunshn_client::pair_link(&format!("{}:{port}", host.ip), &p);
        self.pair_phone.shown = qr_image(&link).map(|image| (link.clone(), image));
        // Take the code off the screen when it stops working.
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(bunshn_client::PAIR_CODE_TTL)
                .await;
            this.update(cx, |app, cx| {
                if app
                    .pair_phone
                    .shown
                    .as_ref()
                    .is_some_and(|(l, _)| *l == link)
                {
                    app.hide_pair_code(cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Ask the local server for its devices, at most every `CLIENTS_EVERY`. The reply and a
    /// later timer redraw the page, which asks again: it stops when the page is closed.
    fn fetch_clients(&mut self, cx: &mut Context<Self>) {
        if self
            .pair_phone
            .asked
            .is_some_and(|t| t.elapsed() < CLIENTS_EVERY)
        {
            return;
        }
        let rx = self
            .env(crate::env::LOCAL)
            .and_then(|e| e.dispatch(Request::ListClients));
        let Some(rx) = rx else { return };
        self.pair_phone.asked = Some(std::time::Instant::now());
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Response::Clients(list))) = rx.recv().await {
                this.update(cx, |app, cx| {
                    app.pair_phone.clients = list;
                    cx.notify();
                })
                .ok();
            }
            cx.background_executor().timer(CLIENTS_EVERY).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    fn confirm_remove_device(
        &mut self,
        (id, name): (i64, String),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let app = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let app = app.clone();
            alert
                .title(format!("Remove {name}?"))
                .description("It is cut off from this computer until you pair it again.")
                .confirm()
                .ok_text("Remove")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Cancel")
                .on_ok(move |_, window, cx| {
                    app.update(cx, |app, cx| app.remove_device(id, window, cx));
                    true
                })
        });
    }

    fn remove_device(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let rx = self
            .env(crate::env::LOCAL)
            .and_then(|e| e.dispatch(Request::RemoveDevice { id }));
        cx.spawn_in(window, async move |this, cx| {
            let reply = match rx {
                Some(rx) => rx.recv().await.ok(),
                None => None,
            };
            this.update_at(cx, |app, window, cx| {
                if let Some(Ok(Response::Clients(list))) = reply {
                    app.pair_phone.clients = list;
                    return cx.notify();
                }
                let why = reply.and_then(Result::err);
                let why = why.unwrap_or_else(|| "the server does not answer".to_owned());
                let note = Notification::error(format!("Device not removed: {why}"));
                window.push_notification(note, cx);
            })
            .ok();
        })
        .detach();
    }

    /// The phones and other computers that may use this one.
    pub(crate) fn device_rows(&self, pal: &Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let devices = self.pair_phone.clients.iter();
        devices
            .filter_map(|c| {
                let id = c.device?;
                let ip = c.addr.rsplit_once(':').map_or(&*c.addr, |(ip, _)| ip);
                let at = crate::timeline::clock_time(c.since * 1000, chrono::Local::now());
                let when = if c.connected {
                    format!("Connected since {at}")
                } else {
                    format!("Last here {at}")
                };
                let device = (id, ip.to_owned());
                let remove = Button::new(SharedString::from(format!("device-rm-{id}")))
                    .icon(crate::sidebar::icon("trash"))
                    .ghost()
                    .small()
                    .tooltip("Remove device")
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.confirm_remove_device(device.clone(), window, cx)
                    }));
                Some(crate::prefs::row(pal, ip, Some(&when), remove))
            })
            .collect()
    }

    /// The rows under "This computer": the address to hand out, and the code for it.
    pub(crate) fn pair_phone_rows(
        &mut self,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let muted = |t: &str| {
            div()
                .text_size(px(crate::theme::text::SM))
                .text_color(pal.muted_fg)
                .child(t.to_owned())
        };
        // Only a server that listens beyond this computer can be reached by a phone.
        // The server takes that setting when it starts.
        self.fetch_clients(cx);
        let (allowed, restart) = (self.settings.listen_public, self.pair_restart());
        let reachable = allowed && !restart;
        let addrs = self
            .pair_phone
            .addrs
            .get_or_insert_with(bunshn_client::host_addrs)
            .clone();
        let pick = self.pair_phone.pick.min(addrs.len().saturating_sub(1));
        let hosts = addrs
            .iter()
            .enumerate()
            .fold(RadioGroup::vertical("pair-host"), |g, (i, a)| {
                g.child(Radio::new(("pair-host", i)).label(format!("{}  {}", a.name, a.ip)))
            })
            .selected_index((!addrs.is_empty()).then_some(pick))
            .on_click(cx.listener(|app, ix: &usize, _, cx| {
                app.pair_phone.pick = *ix;
                if app.pair_phone.shown.is_some() {
                    app.show_pair_code(cx);
                }
                cx.notify();
            }));
        let shown = self.pair_phone.shown.is_some();
        let toggle = Button::new("pair-show")
            .label(if shown { "Hide code" } else { "Show code" })
            .small()
            .disabled(!reachable || addrs.is_empty())
            .on_click(cx.listener(|app, _, _, cx| {
                if app.pair_phone.shown.is_some() {
                    app.hide_pair_code(cx);
                } else {
                    // Networks come and go (Tailscale up or down): read them again.
                    app.pair_phone.addrs = Some(bunshn_client::host_addrs());
                    app.show_pair_code(cx);
                }
                cx.notify();
            }));
        let hint = if !allowed {
            "Turn on \"Allow other devices\" first"
        } else if restart {
            "Quit Bunshn from the tray and reopen it first"
        } else if addrs.is_empty() {
            "This computer has no network address"
        } else {
            "A phone scans it, another computer takes its link in Add environment. Works once, for 5 minutes"
        };
        let mut rows = vec![
            crate::prefs::row(
                pal,
                "Address for other devices",
                Some("The network they reach this computer on"),
                if addrs.is_empty() {
                    muted("none found").into_any_element()
                } else {
                    hosts.into_any_element()
                },
            ),
            crate::prefs::row(pal, "Pair a device", Some(hint), toggle),
        ];
        if let Some((link, image)) = &self.pair_phone.shown {
            let link = link.clone();
            rows.push(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .p(px(16.))
                    .child(
                        img(ImageSource::Render(image.clone()))
                            .size(px(240.))
                            .rounded(px(8.)),
                    )
                    .child(
                        Button::new("pair-copy")
                            .label("Copy link")
                            .small()
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(link.clone()));
                            }),
                    )
                    .into_any_element(),
            );
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_code_is_a_square_picture() {
        let image = super::qr_image("bunshn://pair?addr=100.64.0.1:7878&fp=ab&token=cd").unwrap();
        let size = image.size(0);
        assert_eq!(size.width, size.height);
        assert!(size.width.0 > 100);
    }
}
