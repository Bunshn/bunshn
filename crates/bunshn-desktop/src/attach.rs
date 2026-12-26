//! Files and pictures that go with a message: added with the "+" button, by dropping or by
//! pasting, uploaded at once to the server that keeps the message box, and shown as chips and
//! thumbnails in the box and on the sent message.

use std::{
    cell::RefCell,
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context as _, Result, ensure};
use bunshn_protocol::{Attachment, MAX_ATTACHMENT, MAX_ATTACHMENTS, MessageTo, Request, Response};
use gpui_kit::component::{
    Sizable as _, Size, WindowExt as _,
    button::{Button, ButtonVariants as _},
    input::Textarea,
    notification::Notification,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use image::Frame;

use crate::{
    BunshnApp,
    files::size_label,
    linked_image::{self, Source},
    sidebar::icon,
    theme,
};

/// Thumbnails kept in memory; the longest unseen one goes first.
const THUMBS: usize = 100;
/// The longer edge of a thumbnail, in pixels.
const THUMB_EDGE: u32 = 256;

/// One that is on its way to the server.
pub(crate) struct Upload {
    id: u64,
    pub to: MessageTo,
    name: String,
}

enum Thumb {
    Loading,
    Ready(Arc<RenderImage>),
    Failed,
}

/// The small pictures of attachments, by id.
#[derive(Default)]
pub(crate) struct Thumbs(RefCell<VecDeque<(String, Thumb)>>);

impl Thumbs {
    /// The picture, or whether it is still to be asked for.
    fn get(&self, id: &str) -> Result<Arc<RenderImage>, bool> {
        let mut list = self.0.borrow_mut();
        let Some(at) = list.iter().position(|(key, _)| key == id) else {
            list.push_back((id.to_owned(), Thumb::Loading));
            return Err(true);
        };
        let entry = list.remove(at).expect("found above");
        let found = match &entry.1 {
            Thumb::Ready(image) => Ok(image.clone()),
            _ => Err(false),
        };
        list.push_back(entry);
        found
    }

    fn put(&self, id: &str, image: Option<Arc<RenderImage>>, cx: &mut App) {
        let mut list = self.0.borrow_mut();
        list.retain(|(key, _)| key != id);
        list.push_back((id.to_owned(), image.map_or(Thumb::Failed, Thumb::Ready)));
        if list.len() > THUMBS
            && let Some((_, Thumb::Ready(old))) = list.pop_front()
        {
            linked_image::free(old, cx);
        }
    }

    /// Ask again for the ones that did not come, at a connect.
    pub(crate) fn retry(&self) {
        let ready = |(_, t): &(String, Thumb)| matches!(t, Thumb::Ready(_));
        self.0.borrow_mut().retain(ready);
    }
}

/// Something the user adds.
pub(crate) enum Added {
    File(PathBuf),
    Picture(Image),
}

/// Ready to upload.
struct File {
    name: String,
    data: Vec<u8>,
    thumb: Option<Arc<RenderImage>>,
}

impl Added {
    fn name(&self) -> String {
        match self {
            Self::File(path) => file_name(path),
            Self::Picture(_) => "picture".into(),
        }
    }

    /// Read it, off the main thread.
    fn read(self) -> Result<File> {
        let (name, data) = match self {
            Self::File(path) => {
                let about = std::fs::metadata(&path)?;
                ensure!(!about.is_dir(), "it is a folder");
                fits(about.len())?;
                (file_name(&path), std::fs::read(&path)?)
            }
            Self::Picture(image) => {
                let kind = image::guess_format(&image.bytes).ok();
                // What every harness and model reads. Windows hands over most as bitmaps.
                let known = match kind {
                    Some(image::ImageFormat::Png) => Some("png"),
                    Some(image::ImageFormat::Jpeg) => Some("jpg"),
                    Some(image::ImageFormat::Gif) => Some("gif"),
                    Some(image::ImageFormat::WebP) => Some("webp"),
                    _ => None,
                };
                match known {
                    Some(end) => (format!("picture.{end}"), image.bytes),
                    None => {
                        let picture = linked_image::pixels(&image.bytes)?;
                        let mut png = std::io::Cursor::new(Vec::new());
                        picture.write_to(&mut png, image::ImageFormat::Png)?;
                        ("picture.png".into(), png.into_inner())
                    }
                }
            }
        };
        ensure!(!data.is_empty(), "it is empty");
        fits(data.len() as u64)?;
        let thumb = thumbnail(&data).ok();
        Ok(File { name, data, thumb })
    }
}

fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

fn fits(size: u64) -> Result<()> {
    let most = size_label(MAX_ATTACHMENT as u64);
    ensure!(
        size <= MAX_ATTACHMENT as u64,
        "it has {}, the most is {most}",
        size_label(size)
    );
    Ok(())
}

fn thumbnail(bytes: &[u8]) -> Result<Arc<RenderImage>> {
    let image = linked_image::pixels(bytes)?;
    let small = if image.width().max(image.height()) > THUMB_EDGE {
        image.thumbnail(THUMB_EDGE, THUMB_EDGE)
    } else {
        image
    };
    let pixels = linked_image::bgra(small);
    Ok(Arc::new(RenderImage::new([Frame::new(pixels)])))
}

/// What a paste attaches: copied files, or a picture that has no text beside it (a copied
/// spreadsheet cell is both, and there the text is meant).
fn pasted(item: &ClipboardItem) -> Vec<Added> {
    let mut files = Vec::new();
    let mut picture = None;
    let mut text = false;
    for entry in &item.entries {
        match entry {
            ClipboardEntry::ExternalPaths(p) => {
                files.extend(p.paths().iter().cloned().map(Added::File));
            }
            ClipboardEntry::Image(i) => picture = Some(Added::Picture(i.clone())),
            ClipboardEntry::String(s) => text |= !s.text.trim().is_empty(),
        }
    }
    if files.is_empty() && !text {
        files.extend(picture);
    }
    files
}

/// The names of attachments, for a message without text.
pub(crate) fn names(list: &[Attachment]) -> String {
    let names: Vec<&str> = list.iter().map(|a| a.name.as_str()).collect();
    names.join(", ")
}

/// What a list shows for a message: its first line, or the first file.
pub(crate) fn first_line<'a>(text: &'a str, list: &'a [Attachment]) -> &'a str {
    let line = text.lines().next().filter(|l| !l.is_empty());
    line.or(list.first().map(|a| a.name.as_str()))
        .unwrap_or_default()
}

impl BunshnApp {
    /// Add to the message box that writes to `to`, and upload.
    pub(crate) fn attach(
        &mut self,
        to: &MessageTo,
        mut added: Vec<Added>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let has = self.typed(to, cx).attachments.len()
            + self.unsent.uploads.iter().filter(|u| u.to == *to).count();
        let room = MAX_ATTACHMENTS.saturating_sub(has);
        if added.len() > room {
            added.truncate(room);
            let note = format!("A message takes at most {MAX_ATTACHMENTS} attachments");
            window.push_notification(Notification::warning(note), cx);
        }
        for one in added {
            self.unsent.uploaded += 1;
            let id = self.unsent.uploaded;
            let name = one.name();
            self.unsent.uploads.push(Upload {
                id,
                to: to.clone(),
                name: name.clone(),
            });
            cx.spawn_in(window, async move |this, cx| {
                let done = match smol::unblock(move || one.read()).await {
                    Ok(File { name, data, thumb }) => {
                        let sent = this.update(cx, |app, _| {
                            let up = app.unsent.uploads.iter().find(|u| u.id == id)?;
                            let env = app.unsent_env(&up.to).filter(|e| e.connected())?;
                            env.dispatch(Request::UploadAttachment { name, data })
                        });
                        let reply = match sent {
                            Ok(Some(rx)) => rx.recv().await.ok(),
                            _ => None,
                        };
                        match reply {
                            Some(Ok(Response::Attachment(a))) => Ok((a, thumb)),
                            Some(Err(e)) => Err(e.to_string()),
                            _ => Err("the environment is not connected".into()),
                        }
                    }
                    Err(e) => Err(e.to_string()),
                };
                this.update_in(cx, |app, window, cx| {
                    let uploads = &mut app.unsent.uploads;
                    // Taken out again meanwhile?
                    let Some(at) = uploads.iter().position(|u| u.id == id) else {
                        return;
                    };
                    let to = uploads.remove(at).to;
                    match done {
                        Ok((a, thumb)) => {
                            if thumb.is_some() {
                                app.unsent.thumbs.put(&a.id, thumb, cx);
                            }
                            app.edit_attached(&to, |list| list.push(a), cx);
                        }
                        Err(e) => {
                            let note = format!("Could not attach {name}: {e}");
                            window.push_notification(Notification::error(note), cx);
                        }
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    fn pick_files(&mut self, to: MessageTo, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                let files = paths.into_iter().map(Added::File).collect();
                this.update_in(cx, |app, window, cx| app.attach(&to, files, window, cx))
                    .ok();
            }
        })
        .detach();
    }

    /// The "+" of a message box.
    pub(crate) fn attach_button(&self, live: bool, cx: &mut Context<Self>) -> Button {
        use gpui_kit::component::Disableable as _;
        Button::new("attach")
            .ghost()
            .small()
            .icon(icon("plus"))
            .tooltip("Attach files")
            .disabled(!live)
            .on_click(cx.listener(|app, _, window, cx| {
                if let Some(to) = app.unsent.to.clone() {
                    app.pick_files(to, window, cx);
                }
            }))
    }

    /// A message box that takes pasted pictures and files.
    pub(crate) fn pastes(&self, input: Textarea, to: MessageTo, cx: &Context<Self>) -> Textarea {
        let app = cx.entity().downgrade();
        input.on_paste(move |item, window, cx| {
            let added = pasted(item);
            !added.is_empty()
                && app
                    .update(cx, |app, cx| app.attach(&to, added, window, cx))
                    .is_ok()
        })
    }

    /// `el` takes files dropped on it, for the box that writes to `to`.
    pub(crate) fn drops(&self, el: Div, to: MessageTo, cx: &mut Context<Self>) -> Div {
        let mark = theme::palette(cx).primary;
        el.drag_over::<ExternalPaths>(move |s, _, _, _| s.border_color(mark))
            .on_drop(
                cx.listener(move |app, dropped: &ExternalPaths, window, cx| {
                    let files = dropped.paths().iter().cloned().map(Added::File);
                    app.attach(&to, files.collect(), window, cx);
                }),
            )
    }

    /// What is attached in a message box, and on its way there, each with an x.
    pub(crate) fn render_attached(&self, to: &MessageTo, cx: &mut Context<Self>) -> Option<Div> {
        let list = self.typed(to, cx).attachments;
        let uploads: Vec<_> = self.unsent.uploads.iter().filter(|u| u.to == *to).collect();
        if list.is_empty() && uploads.is_empty() {
            return None;
        }
        let pal = theme::palette(cx);
        let env = self.unsent_env(to).map(|e| e.cfg.id.clone());
        let env = env.unwrap_or_default();
        let x = |id: SharedString| {
            Button::new(id)
                .ghost()
                .xsmall()
                .icon(icon("x"))
                .tooltip("Remove")
        };
        let done = list.iter().map(|a| {
            let (to, id) = (to.clone(), a.id.clone());
            let x = x(format!("unattach-{}", a.id).into()).on_click(cx.listener(
                move |app, _, _, cx| {
                    app.edit_attached(&to, |list| list.retain(|a| a.id != id), cx);
                    cx.notify();
                },
            ));
            self.render_attachment(&env, a, 52., Some(x), cx)
        });
        let done: Vec<AnyElement> = done.collect();
        let coming = uploads.into_iter().map(|u| {
            let id = u.id;
            let x = x(format!("upload-{id}").into()).on_click(cx.listener(move |app, _, _, cx| {
                app.unsent.uploads.retain(|u| u.id != id);
                cx.notify();
            }));
            chip(&pal)
                .child(crate::sidebar::spinner(&pal, theme::glyph::SM))
                .child(div().min_w_0().truncate().child(u.name.clone()))
                .child(x)
        });
        Some(
            div()
                .flex()
                .flex_wrap()
                .items_end()
                .gap(px(6.))
                .children(done)
                .children(coming),
        )
    }

    /// The attachments of a sent message.
    pub(crate) fn render_sent_attachments(
        &self,
        list: &[Attachment],
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if list.is_empty() {
            return None;
        }
        let env = self.current_env().cfg.id.clone();
        let each = list
            .iter()
            .map(|a| self.render_attachment(&env, a, 96., None, cx));
        let each: Vec<AnyElement> = each.collect();
        let row = div().flex().flex_wrap().justify_end().items_end();
        Some(row.gap(px(6.)).children(each))
    }

    /// A thumbnail that opens the picture, or a chip with the name.
    fn render_attachment(
        &self,
        env: &str,
        a: &Attachment,
        edge: f32,
        x: Option<Button>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = theme::palette(cx);
        let thumb = a.is_image().then(|| self.thumb(env, a, cx)).flatten();
        let Some(thumb) = thumb else {
            return chip(&pal)
                .id(SharedString::from(format!("attached-{}", a.id)))
                .tooltip(crate::panel::tip(format!(
                    "{} · {}",
                    a.name,
                    size_label(a.size)
                )))
                .child(
                    icon(if a.is_image() { "image" } else { "file" })
                        .with_size(Size::Size(px(theme::glyph::MD)))
                        .text_color(pal.muted_fg),
                )
                .child(div().min_w_0().truncate().child(a.name.clone()))
                .children(x)
                .into_any_element();
        };
        let (env, one) = (env.to_owned(), a.clone());
        div()
            .relative()
            .flex_none()
            .child(
                div()
                    .id(SharedString::from(format!("attached-{}", a.id)))
                    .size(px(edge))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(pal.border)
                    .overflow_hidden()
                    .cursor_pointer()
                    .tooltip(crate::panel::tip(a.name.clone()))
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.open_attachment(&env, &one, window, cx)
                    }))
                    .child(
                        img(ImageSource::Render(thumb))
                            .size_full()
                            .rounded(px(7.))
                            .object_fit(ObjectFit::Cover),
                    ),
            )
            .when_some(x, |d, x| {
                d.child(
                    div()
                        .absolute()
                        .top(px(2.))
                        .right(px(2.))
                        .rounded(px(6.))
                        .bg(pal.card.opacity(0.85))
                        .child(x),
                )
            })
            .into_any_element()
    }

    /// The small picture of an attachment, asked for when it is first drawn.
    fn thumb(&self, env: &str, a: &Attachment, cx: &mut Context<Self>) -> Option<Arc<RenderImage>> {
        match self.unsent.thumbs.get(&a.id) {
            Ok(image) => return Some(image),
            Err(false) => return None,
            Err(true) => {}
        }
        let read = Request::ReadAttachment { id: a.id.clone() };
        let rx = self.env(env).and_then(|e| e.dispatch(read));
        let id = a.id.clone();
        cx.spawn(async move |this, cx| {
            let reply = match rx {
                Some(rx) => rx.recv().await.ok(),
                None => None,
            };
            let image = match reply {
                Some(Ok(Response::Image(bytes))) => {
                    smol::unblock(move || thumbnail(&bytes).ok()).await
                }
                _ => None,
            };
            this.update(cx, |app, cx| {
                app.unsent.thumbs.put(&id, image, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        None
    }

    fn open_attachment(
        &mut self,
        env: &str,
        a: &Attachment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let read = Request::ReadAttachment { id: a.id.clone() };
        let bytes = self.env(env).and_then(|e| e.dispatch(read));
        self.linked_images
            .update(cx, |cache, _| cache.bytes = bytes);
        let source = Source::Attachment {
            id: a.id.clone(),
            name: a.name.clone(),
        };
        self.open_image_preview(source, window, cx);
        // Not needed if the picture was still there.
        self.linked_images.update(cx, |cache, _| cache.bytes = None);
    }
}

/// The look of a queued prompt's chip.
fn chip(pal: &theme::Palette) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .min_h(px(24.))
        .max_w(px(260.))
        .px(px(8.))
        .rounded(px(8.))
        .border_1()
        .border_color(pal.border)
        .bg(pal.card)
        .text_size(px(theme::text::SM))
}

/// The bytes of an answer to `ReadAttachment`.
pub(crate) async fn attached_bytes(
    reply: Option<async_channel::Receiver<crate::net::Reply>>,
) -> Result<Vec<u8>> {
    let reply = reply.context("The picture is not at hand; open it again")?;
    match reply.recv().await {
        Ok(Ok(Response::Image(bytes))) => Ok(bytes),
        Ok(Err(e)) => Err(anyhow::anyhow!("{e}")),
        _ => Err(anyhow::anyhow!("The environment is not connected")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bitmap() -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        let picture = image::DynamicImage::new_rgb8(600, 300);
        picture.write_to(&mut out, image::ImageFormat::Bmp).unwrap();
        out.into_inner()
    }

    #[core::prelude::v1::test]
    fn a_paste_attaches_files_and_lone_pictures() {
        let picture =
            || ClipboardEntry::Image(Image::from_bytes(gpui_kit::ImageFormat::Bmp, bitmap()));
        let text = |t: &str| ClipboardEntry::String(ClipboardString::new(t.into()));
        let count = |entries| pasted(&ClipboardItem { entries }).len();
        assert_eq!(count(vec![picture()]), 1);
        assert_eq!(count(vec![text("a cell"), picture()]), 0);
        assert_eq!(count(vec![text("words")]), 0);
        let paths = ExternalPaths(["a.txt".into(), "b.png".into()].into_iter().collect());
        let files = ClipboardEntry::ExternalPaths(paths);
        assert_eq!(count(vec![text("a.txt"), files, picture()]), 2);
    }

    #[core::prelude::v1::test]
    fn a_pasted_bitmap_becomes_a_png_with_a_thumbnail() {
        let image = Image::from_bytes(gpui_kit::ImageFormat::Bmp, bitmap());
        let file = Added::Picture(image).read().unwrap();
        assert_eq!(file.name, "picture.png");
        let png = image::guess_format(&file.data).unwrap();
        assert_eq!(png, image::ImageFormat::Png);
        let size = file.thumb.unwrap().size(0);
        assert_eq!((size.width.0, size.height.0), (256, 128));
    }

    #[core::prelude::v1::test]
    fn what_is_too_big_or_no_file_is_refused() {
        assert!(fits(MAX_ATTACHMENT as u64).is_ok());
        let e = fits(MAX_ATTACHMENT as u64 + 1).unwrap_err().to_string();
        assert!(e.contains("10.0 MB"), "{e}");
        assert!(Added::File(std::env::temp_dir()).read().is_err());
    }
}
