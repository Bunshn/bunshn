//! Settings > Environments > "This computer": let phones and other machines reach this
//! computer's server, and pair a phone by QR code. The code carries the address picked from
//! this machine's networks (Tailscale, Wi-Fi, Ethernet) plus the certificate and token.

use std::sync::Arc;

use bunshn_client::HostAddr;
use gpui_kit::component::{
    Disableable as _, Sizable as _,
    button::Button,
    radio::{Radio, RadioGroup},
};
use gpui_kit::*;

use crate::BunshnApp;
use crate::theme::Palette;

#[derive(Default)]
pub struct PairPhone {
    /// This machine's addresses, read when the settings page first shows them.
    addrs: Option<Vec<HostAddr>>,
    pick: usize,
    /// The link on show and its QR code. Hidden by default: it holds the token.
    shown: Option<(String, Arc<RenderImage>)>,
    /// "Allow other devices" was turned on in this run; the running server predates it.
    pub(crate) restart: bool,
    /// Who the local server says is connected, and when it was last asked.
    clients: Vec<bunshn_protocol::ClientInfo>,
    asked: Option<std::time::Instant>,
}

/// How often the list of connected devices is read while it is on screen.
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
    /// Take the QR code off the screen and out of the GPU.
    pub(crate) fn hide_pair_code(&mut self, cx: &mut Context<Self>) {
        if let Some((_, image)) = self.pair_phone.shown.take() {
            cx.drop_image(image, None);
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
        p.token = code;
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

    /// Ask the local server who is connected, at most every `CLIENTS_EVERY`. The reply and a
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
            .and_then(|e| e.dispatch(bunshn_protocol::Request::ListClients));
        let Some(rx) = rx else { return };
        self.pair_phone.asked = Some(std::time::Instant::now());
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(bunshn_protocol::Response::Clients(list))) = rx.recv().await {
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
        let devices: Vec<String> = self
            .pair_phone
            .clients
            .iter()
            .filter(|c| !c.local)
            .map(|c| {
                let ip = c
                    .addr
                    .rsplit_once(':')
                    .map_or(c.addr.as_str(), |(ip, _)| ip);
                let at = crate::timeline::clock_time(c.since * 1000, chrono::Local::now());
                format!("{ip}  since {at}")
            })
            .collect();
        let (allowed, restart) = (self.settings.listen_public, self.pair_phone.restart);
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
            .label(if shown { "Hide code" } else { "Show QR code" })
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
            "The Bunshn app scans it: Pair > Scan QR code. A code works once, for 5 minutes"
        };
        let mut rows = vec![
            crate::prefs::row(
                pal,
                "Address for other devices",
                Some("The network your phone reaches this computer on"),
                if addrs.is_empty() {
                    muted("none found").into_any_element()
                } else {
                    hosts.into_any_element()
                },
            ),
            crate::prefs::row(pal, "Pair a phone", Some(hint), toggle),
            crate::prefs::row(
                pal,
                "Connected devices",
                Some("Phones and other computers connected right now"),
                if devices.is_empty() {
                    muted("none").into_any_element()
                } else {
                    div()
                        .flex()
                        .flex_col()
                        .items_end()
                        .text_size(px(crate::theme::text::SM))
                        .children(devices)
                        .into_any_element()
                },
            ),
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
