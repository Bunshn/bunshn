//! Files pasted or dropped on a message box. They are uploaded at once and shown as chips above
//! the text; the message then names them (`Request::SendWithFiles`). Chips live as long as the app:
//! the server keeps only their bytes, not which box they were in.

use std::{
    collections::HashMap,
    io::Cursor,
    path::{Path, PathBuf},
    sync::Arc,
};

use bunshn_protocol::{
    MAX_ATTACHMENT, MAX_ATTACHMENTS, MessageTo, Request, Response, Role, ThreadId,
    split_attachments,
};
use gpui_kit::component::{
    Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    notification::Notification,
};
use gpui_kit::component::{WindowExt as _, input::Textarea};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{BunshnApp, sidebar::icon, theme::palette, timeline::Item};

/// A thumbnail's longest edge, in pixels.
const THUMB: u32 = 192;

pub(crate) struct Chip {
    key: u64,
    pub name: String,
    /// Bytes; 0 when not known.
    size: u64,
    thumb: Option<Arc<Image>>,
    state: State,
}

enum State {
    Uploading,
    /// Uploaded under this id.
    Ready(String),
    /// With the server already, at this path: part of an earlier message that is edited.
    Kept(String),
    Failed(String),
}

#[derive(Default)]
pub(crate) struct Attachments {
    boxes: HashMap<MessageTo, Vec<Chip>>,
    /// Thumbnails of the images that messages name, by server path; `None` while on the way, or
    /// if there is none.
    thumbs: HashMap<String, Option<Arc<Image>>>,
    next: u64,
}

/// The last part of a path, with either system's separator.
fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn is_image_name(name: &str) -> bool {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    matches!(
        ext.as_deref(),
        Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp")
    )
}

/// The files of a message to show thumbnails of. Only of the user's messages: an agent's reply
/// that looks like a list would make this client read what it names. Each once, and no more than a
/// prompt takes.
fn thumb_paths(role: Role, text: &str) -> Vec<&str> {
    let mut paths = match role {
        Role::User => split_attachments(text).0,
        _ => Vec::new(),
    };
    let mut seen = std::collections::HashSet::new();
    paths.retain(|p| seen.insert(*p));
    paths.truncate(MAX_ATTACHMENTS);
    // Not a name standing in for a path while a message is on its way.
    paths.retain(|p| (p.starts_with('/') || p.contains(":\\")) && is_image_name(p));
    paths
}

fn thumbnail(bytes: &[u8]) -> Option<Arc<Image>> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let small = reader.decode().ok()?.thumbnail(THUMB, THUMB);
    let mut png = Cursor::new(Vec::new());
    small.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(Arc::new(Image::from_bytes(
        ImageFormat::Png,
        png.into_inner(),
    )))
}

/// What a paste attaches instead of inserting text.
enum Pasted {
    Files(Vec<PathBuf>),
    Image(Image),
}

/// Text wins: programs such as Office and browsers put a picture of the text beside it. Only a
/// clipboard without usable text gives its files or its picture.
fn pasted(item: &ClipboardItem) -> Option<Pasted> {
    let has_text = item
        .entries()
        .iter()
        .any(|e| matches!(e, ClipboardEntry::String(s) if !s.text().trim().is_empty()));
    if has_text {
        return None;
    }
    let files = item.entries().iter().find_map(|e| match e {
        ClipboardEntry::ExternalPaths(p) => Some(Pasted::Files(p.paths().to_vec())),
        _ => None,
    });
    files.or_else(|| {
        item.entries().iter().find_map(|e| match e {
            ClipboardEntry::Image(i) if !i.bytes.is_empty() => Some(Pasted::Image(i.clone())),
            _ => None,
        })
    })
}

/// A clipboard picture as a file: a bitmap becomes a PNG.
fn image_file(image: Image) -> Result<(&'static str, Vec<u8>), String> {
    Ok(match image.format {
        ImageFormat::Png => ("pasted-image.png", image.bytes),
        ImageFormat::Jpeg => ("pasted-image.jpg", image.bytes),
        ImageFormat::Gif => ("pasted-image.gif", image.bytes),
        ImageFormat::Webp => ("pasted-image.webp", image.bytes),
        ImageFormat::Svg => ("pasted-image.svg", image.bytes),
        _ => {
            let failed = |e| format!("Could not read the pasted image: {e}");
            let bitmap = image::load_from_memory(&image.bytes).map_err(failed)?;
            let mut png = Cursor::new(Vec::new());
            bitmap
                .write_to(&mut png, image::ImageFormat::Png)
                .map_err(failed)?;
            ("pasted-image.png", png.into_inner())
        }
    })
}

fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.is_dir() {
        return Err("Folders can't be attached".into());
    }
    if meta.len() > MAX_ATTACHMENT as u64 {
        return Err(too_large());
    }
    std::fs::read(path).map_err(|e| e.to_string())
}

fn too_large() -> String {
    format!("Larger than {} MiB", MAX_ATTACHMENT >> 20)
}

fn notice(text: String, window: &mut Window, cx: &mut App) {
    window.push_notification(Notification::error(text), cx);
}

/// The files of one box, as a message takes them.
#[derive(Default)]
pub(crate) struct Taken(Vec<Chip>);

impl Taken {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The ids of the uploads.
    pub fn ids(&self) -> Vec<String> {
        let id = |c: &Chip| match &c.state {
            State::Ready(id) => Some(id.clone()),
            _ => None,
        };
        self.0.iter().filter_map(id).collect()
    }

    /// `text` with the files the server has from an earlier message.
    pub fn text(&self, text: &str) -> String {
        let kept = |c: &Chip| match &c.state {
            State::Kept(path) => Some(path.clone()),
            _ => None,
        };
        let kept: Vec<_> = self.0.iter().filter_map(kept).collect();
        bunshn_protocol::with_attachments(&kept, text)
    }

    /// What the chat shows until the server's copy of the message arrives.
    pub fn shown(&self, text: &str) -> String {
        let names: Vec<_> = self.0.iter().map(|c| c.name.clone()).collect();
        bunshn_protocol::with_attachments(&names, text)
    }
}

impl BunshnApp {
    /// Ctrl+V in the message box of `to`: true when it attached what is on the clipboard, false
    /// to paste it as text.
    pub(crate) fn paste_into(
        &mut self,
        to: &MessageTo,
        item: &ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match pasted(item) {
            Some(Pasted::Files(paths)) => self.attach_paths(to, &paths, window, cx),
            Some(Pasted::Image(image)) => {
                self.attach(to, "pasted-image.png".into(), window, cx, move || {
                    image_file(image)
                })
            }
            None => return false,
        }
        true
    }

    /// Attach files of this computer, pasted or dropped.
    pub(crate) fn attach_paths(
        &mut self,
        to: &MessageTo,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for path in paths {
            if path.is_dir() {
                notice("Folders can't be attached".into(), window, cx);
                continue;
            }
            let name = path
                .file_name()
                .map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned());
            let (path, named) = (path.clone(), name.clone());
            self.attach(to, name, window, cx, move || Ok((named, read_file(&path)?)));
        }
    }

    /// The "+" of the composer: pick files of this computer.
    pub(crate) fn attach_button(&self, live: bool, cx: &mut Context<Self>) -> Button {
        Button::new("attach")
            .ghost()
            .small()
            .icon(icon("plus"))
            .tooltip("Attach files")
            .disabled(!live)
            .on_click(cx.listener(|app, _, window, cx| {
                let Some(to) = app.unsent.to.clone() else {
                    return;
                };
                let picked = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: true,
                    prompt: Some("Attach".into()),
                });
                cx.spawn_in(window, async move |this, cx| {
                    if let Ok(Ok(Some(paths))) = picked.await {
                        this.update_in(cx, |app, window, cx| {
                            app.attach_paths(&to, &paths, window, cx)
                        })
                        .ok();
                    }
                })
                .detach();
            }))
    }

    /// Add a chip to the box of `to`, read its file off the window's thread and upload it.
    fn attach<N: Into<String> + Send + 'static>(
        &mut self,
        to: &MessageTo,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
        read: impl FnOnce() -> Result<(N, Vec<u8>), String> + Send + 'static,
    ) {
        let chips = self.attached.boxes.entry(to.clone()).or_default();
        if chips.len() >= MAX_ATTACHMENTS {
            let text = format!("A message takes at most {MAX_ATTACHMENTS} files");
            return notice(text, window, cx);
        }
        self.attached.next += 1;
        let key = self.attached.next;
        chips.push(Chip {
            key,
            name,
            size: 0,
            thumb: None,
            state: State::Uploading,
        });
        cx.notify();
        let read = cx.background_executor().spawn(async move {
            let (name, bytes) = read()?;
            if bytes.len() > MAX_ATTACHMENT {
                return Err(too_large());
            }
            let thumb = thumbnail(&bytes);
            Ok((name.into(), thumb, bytes))
        });
        cx.spawn_in(window, async move |this, cx| {
            let read = read.await;
            this.update_in(cx, |app, window, cx| {
                // Removed, or moved to another box, meanwhile.
                let Some(to) = app.box_of_chip(key) else {
                    return;
                };
                let (name, thumb, bytes) = match read {
                    Ok(read) => read,
                    Err(why) => return app.chip_state(key, State::Failed(why), cx),
                };
                let size = bytes.len() as u64;
                if let Some(chip) = app.chip(key) {
                    (chip.name, chip.size, chip.thumb) = (name.clone(), size, thumb);
                }
                let Some(env) = app.unsent_env(&to).map(|e| e.cfg.id.clone()) else {
                    return;
                };
                if !app.env(&env).is_some_and(|e| e.connected()) {
                    return app.chip_state(key, State::Failed("Not connected".into()), cx);
                }
                let upload = Request::Upload { to, name, bytes };
                app.request_to(&env, upload, window, cx, move |app, reply, _, cx| {
                    let state = match reply {
                        Some(Ok(Response::Uploaded(id))) => State::Ready(id),
                        Some(Err(why)) => State::Failed(why),
                        _ => State::Failed("The upload was lost".into()),
                    };
                    app.chip_state(key, state, cx);
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn box_of_chip(&self, key: u64) -> Option<MessageTo> {
        let mut boxes = self.attached.boxes.iter();
        let (to, _) = boxes.find(|(_, chips)| chips.iter().any(|c| c.key == key))?;
        Some(to.clone())
    }

    fn chip(&mut self, key: u64) -> Option<&mut Chip> {
        let mut chips = self.attached.boxes.values_mut().flatten();
        chips.find(|c| c.key == key)
    }

    fn chip_state(&mut self, key: u64, state: State, cx: &mut Context<Self>) {
        if let Some(chip) = self.chip(key) {
            chip.state = state;
            cx.notify();
        }
    }

    fn chips(&self, to: &MessageTo) -> &[Chip] {
        self.attached.boxes.get(to).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn has_attached(&self, to: &MessageTo) -> bool {
        !self.chips(to).is_empty()
    }

    pub(crate) fn uploading(&self, to: &MessageTo) -> bool {
        let busy = |c: &Chip| matches!(c.state, State::Uploading);
        self.chips(to).iter().any(busy)
    }

    /// Why the box of `to` cannot be sent yet. An upload in progress only makes it wait.
    pub(crate) fn attach_blocks(&self, to: &MessageTo, window: &mut Window, cx: &mut App) -> bool {
        let failed = |c: &Chip| matches!(c.state, State::Failed(_));
        if self.chips(to).iter().any(failed) {
            notice("Remove the file that failed first".into(), window, cx);
            return true;
        }
        self.uploading(to)
    }

    pub(crate) fn take_attached(&mut self, to: &MessageTo) -> Taken {
        Taken(self.attached.boxes.remove(to).unwrap_or_default())
    }

    /// Put files back before those attached since, or move them to another box.
    pub(crate) fn give_attached(&mut self, to: &MessageTo, taken: Taken) {
        if !taken.is_empty() {
            let chips = self.attached.boxes.entry(to.clone()).or_default();
            chips.splice(0..0, taken.0);
        }
    }

    /// The box's text goes to another one: its files too. Uploads are with one server.
    pub(crate) fn move_attached(&mut self, from: &MessageTo, to: &MessageTo) {
        let env = |to| self.unsent_env(to).map(|e| e.cfg.id.clone());
        let other = env(from) != env(to);
        let mut taken = self.take_attached(from);
        if other {
            for c in &mut taken.0 {
                c.state = State::Failed("Attach it again: another environment".into());
            }
        }
        self.give_attached(to, taken);
    }

    /// A message's text goes back into a box: the files it names become chips there, and the rest
    /// is the text.
    pub(crate) fn unattach(&mut self, to: &MessageTo, text: String) -> String {
        let (paths, rest) = split_attachments(&text);
        if paths.is_empty() {
            return text;
        }
        let rest = rest.into_owned();
        for path in paths {
            self.attached.next += 1;
            let chip = Chip {
                key: self.attached.next,
                name: file_name(path).to_owned(),
                size: 0,
                thumb: self.attached.thumbs.get(path).cloned().flatten(),
                state: State::Kept(path.to_owned()),
            };
            let chips = self.attached.boxes.entry(to.clone()).or_default();
            let there = |c: &Chip| matches!(&c.state, State::Kept(p) if p == path);
            if !chips.iter().any(there) {
                chips.push(chip);
            }
        }
        rest
    }

    /// The chips above the text of the box of `to`.
    pub(crate) fn render_chips(&self, to: &MessageTo, cx: &mut Context<Self>) -> Option<Div> {
        let chips = self.chips(to);
        if chips.is_empty() {
            return None;
        }
        let pal = palette(cx);
        let chip = |c: &Chip| {
            let (note, failed) = match &c.state {
                State::Uploading => ("uploading…".to_owned(), false),
                State::Failed(why) => (why.clone(), true),
                _ if c.size > 0 => (crate::files::size_label(c.size), false),
                _ => (String::new(), false),
            };
            let (to, key) = (to.clone(), c.key);
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .max_w(px(320.))
                .pl(px(6.))
                .py(px(3.))
                .rounded(px(8.))
                .border_1()
                .border_color(if failed { pal.error_fg } else { pal.border })
                .text_size(px(crate::theme::text::SM))
                .map(|d| match &c.thumb {
                    Some(t) => d.child(
                        img(t.clone())
                            .size(px(32.))
                            .flex_none()
                            .rounded(px(4.))
                            .object_fit(ObjectFit::Cover),
                    ),
                    None => d.child(icon("file").with_size(px(crate::theme::glyph::MD))),
                })
                .child(div().min_w_0().truncate().child(c.name.clone()))
                .child(
                    div()
                        .flex_none()
                        .max_w(px(180.))
                        .truncate()
                        .text_color(if failed { pal.error_fg } else { pal.muted_fg })
                        .child(note),
                )
                .child(
                    Button::new(("detach", key))
                        .ghost()
                        .xsmall()
                        .icon(icon("x"))
                        .tooltip("Remove")
                        .on_click(cx.listener(move |app, _, _, cx| {
                            if let Some(chips) = app.attached.boxes.get_mut(&to) {
                                chips.retain(|c| c.key != key);
                                cx.notify();
                            }
                        })),
                )
        };
        Some(
            div()
                .flex()
                .flex_wrap()
                .gap(px(4.))
                .children(chips.iter().map(chip)),
        )
    }

    /// The text area of the box of `to`, which takes pasted files and pictures.
    pub(crate) fn paste_area(
        &self,
        to: Option<MessageTo>,
        area: Textarea,
        cx: &mut Context<Self>,
    ) -> Textarea {
        let Some(to) = to else {
            return area;
        };
        let app = cx.entity();
        area.on_paste(move |item, window, cx| {
            app.update(cx, |app, cx| app.paste_into(&to, item, window, cx))
        })
    }

    /// Take files dropped on `card`, the message box of `to`.
    pub(crate) fn drop_area(
        &self,
        to: Option<MessageTo>,
        card: Div,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(to) = to else {
            return card;
        };
        let over = palette(cx).accent;
        card.drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(over))
            .on_drop(cx.listener(move |app, paths: &ExternalPaths, window, cx| {
                app.attach_paths(&to, paths.paths(), window, cx)
            }))
    }

    /// The files a sent message names: thumbnails of images, names of the rest.
    pub(crate) fn render_sent_files(&self, paths: &[&str], cx: &App) -> Div {
        let pal = palette(cx);
        let file = |path: &&str| {
            let name = SharedString::from(file_name(path).to_owned());
            match self.attached.thumbs.get(*path).cloned().flatten() {
                Some(t) => img(t)
                    .h(px(96.))
                    .max_w(px(240.))
                    .rounded(px(10.))
                    .into_any_element(),
                None => div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(pal.border)
                    .text_size(px(crate::theme::text::SM))
                    .child(icon("file").with_size(px(crate::theme::glyph::MD)))
                    .child(name)
                    .into_any_element(),
            }
        };
        div()
            .flex()
            .flex_wrap()
            .items_end()
            .justify_end()
            .gap(px(6.))
            .children(paths.iter().map(file))
    }

    /// Ask for the thumbnails of the images that the chats on screen name and that are not here.
    pub(crate) fn sync_thumbs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = self.kids.panel.as_ref();
        let panel = panel.and_then(|id| Some((id, self.kids.tl.get(id)?)));
        let open = self.selected.as_ref().map(|id| (id, &self.tl));
        let mut wanted: Vec<(ThreadId, String)> = Vec::new();
        for (id, tl) in open.into_iter().chain(panel) {
            for item in &tl.items {
                let Item::Msg { role, text, .. } = item else {
                    continue;
                };
                for path in thumb_paths(*role, text) {
                    let known = self.attached.thumbs.contains_key(path)
                        || wanted.iter().any(|(_, p)| p == path);
                    if !known {
                        wanted.push((id.clone(), path.to_owned()));
                    }
                }
            }
        }
        if wanted.is_empty() || !self.connected() {
            return;
        }
        for (thread_id, path) in wanted {
            self.attached.thumbs.insert(path.clone(), None);
            let req = Request::ReadImage {
                thread_id,
                path: path.clone(),
            };
            self.request_in(req, window, cx, move |_, reply, window, cx| {
                let Some(Ok(Response::Image(bytes))) = reply else {
                    return;
                };
                let small = cx
                    .background_executor()
                    .spawn(async move { thumbnail(&bytes) });
                cx.spawn_in(window, async move |this, cx| {
                    let thumb = small.await;
                    this.update(cx, |app, cx| {
                        app.attached.thumbs.insert(path, thumb);
                        // The row is taller with the picture.
                        app.tl_list.remeasure();
                        app.kids.list.remeasure();
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn thumbnails_only_for_the_users_files_each_once() {
        let paths: Vec<String> = (0..30).map(|n| format!("/a/{}.png", n / 2)).collect();
        let text = bunshn_protocol::with_attachments(&paths, "look");
        assert_eq!(thumb_paths(Role::User, &text).len(), MAX_ATTACHMENTS);
        assert!(thumb_paths(Role::Assistant, &text).is_empty());
        let twice = bunshn_protocol::with_attachments(&paths[..2], "");
        assert_eq!(thumb_paths(Role::User, &twice), ["/a/0.png"]);
    }

    fn clipboard(entries: Vec<ClipboardEntry>) -> ClipboardItem {
        let mut item = ClipboardItem::new_string(String::new());
        item.entries = entries;
        item
    }

    #[core::prelude::v1::test]
    fn text_wins_over_a_picture_of_it() {
        let text = |t: &str| ClipboardItem::new_string(t.into()).entries.remove(0);
        let image = || {
            let png = Image::from_bytes(ImageFormat::Png, vec![1]);
            ClipboardEntry::Image(png)
        };
        let files = ClipboardEntry::ExternalPaths(ExternalPaths(
            [PathBuf::from("a.txt")].into_iter().collect(),
        ));
        assert!(pasted(&clipboard(vec![image(), text("cells")])).is_none());
        assert!(pasted(&clipboard(vec![text("plain")])).is_none());
        let only = pasted(&clipboard(vec![image(), text(" \r\n")]));
        assert!(matches!(only, Some(Pasted::Image(_))));
        let copied = pasted(&clipboard(vec![files]));
        assert!(matches!(copied, Some(Pasted::Files(p)) if p.len() == 1));
    }

    #[core::prelude::v1::test]
    fn a_bitmap_becomes_a_png_and_folders_are_refused() {
        let mut bmp = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(3, 2)
            .write_to(&mut bmp, image::ImageFormat::Bmp)
            .unwrap();
        let (name, bytes) =
            image_file(Image::from_bytes(ImageFormat::Bmp, bmp.into_inner())).unwrap();
        assert_eq!(name, "pasted-image.png");
        assert!(bytes.starts_with(b"\x89PNG") && thumbnail(&bytes).is_some());
        let folder = read_file(&std::env::temp_dir()).unwrap_err();
        assert!(folder.contains("Folders"), "{folder}");
    }
}
