//! Files attached to a message box: pasted, dropped or picked. They are uploaded at once and shown as
//! chips above the text. Once uploaded they are part of the box's unsent message (`unsent.rs`), which
//! the server keeps and every device shows; the message that is sent then names them.

use std::{
    collections::{HashMap, HashSet},
    io::Cursor,
    path::{Path, PathBuf},
    sync::Arc,
};

use bunshn_client::here;
use bunshn_protocol::{
    FileAt, MAX_ATTACHMENT, MAX_ATTACHMENTS, MessageTo, Request, Response, Role, ThreadId,
    UnsentFile, split_attachments,
};
use gpui_kit::component::{
    Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    notification::Notification,
};
use gpui_kit::component::{WindowExt as _, input::Textarea};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::linked_image::{self, Source};
use crate::msgbox::Seat;
use crate::windows::UpdateAt as _;
use crate::{BunshnApp, sidebar::icon, theme::palette, timeline::Item};

/// A thumbnail's longest edge, in pixels.
const THUMB: u32 = 192;

struct Chip {
    key: u64,
    name: String,
    /// Bytes; 0 when not known.
    size: u64,
    thumb: Option<Arc<Image>>,
    /// Until the server has them.
    bytes: Option<Arc<Vec<u8>>>,
    /// Their name on this computer's disk (`bunshn_client::here`), until the server has them.
    disk: Option<String>,
    state: State,
}

enum State {
    /// Being read here, or on its way.
    Uploading,
    /// For the connection.
    Waiting,
    /// The server has it.
    At(FileAt),
    Failed(String),
}

impl Chip {
    fn of(key: u64, f: UnsentFile) -> Self {
        Chip {
            key,
            name: f.name,
            size: f.size,
            thumb: None,
            bytes: None,
            disk: None,
            state: State::At(f.at),
        }
    }

    fn file(&self) -> Option<UnsentFile> {
        let State::At(at) = &self.state else {
            return None;
        };
        Some(UnsentFile {
            at: at.clone(),
            name: self.name.clone(),
            size: self.size,
        })
    }
}

/// The chips of a box that has `files` now: the ones there were, then those the server does not
/// have yet.
fn chips_for(old: Vec<Chip>, files: Vec<UnsentFile>, next: &mut u64) -> Vec<Chip> {
    let (mut there, coming): (Vec<_>, Vec<_>) = old
        .into_iter()
        .partition(|c| matches!(c.state, State::At(_)));
    let mut chips: Vec<Chip> = Vec::new();
    for f in files {
        let same = |c: &Chip| matches!(&c.state, State::At(at) if *at == f.at);
        if let Some(at) = there.iter().position(same) {
            chips.push(there.swap_remove(at));
        } else if !chips.iter().any(same) {
            *next += 1;
            chips.push(Chip::of(*next, f));
        }
    }
    chips.extend(coming);
    chips
}

/// The names of attached files, where a message has no words to show.
pub(crate) fn names(files: &[UnsentFile]) -> String {
    let names: Vec<_> = files.iter().map(|f| f.name.as_str()).collect();
    names.join(", ")
}

#[derive(Default)]
pub(crate) struct Attachments {
    boxes: HashMap<MessageTo, Vec<Chip>>,
    /// Thumbnails of images the server has, by path or upload id; `None` while on the way, or if
    /// there is none.
    thumbs: HashMap<String, Option<Arc<Image>>>,
    next: u64,
    /// The files on this computer's disk.
    disk: HashSet<String>,
}

/// Its key in `Attachments::thumbs`.
fn thumb_key(at: &FileAt) -> &str {
    let (FileAt::Upload(at) | FileAt::Message(at)) = at;
    at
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
            None => {
                if let Some(text) = item.text() {
                    self.remember_paste(to, text);
                }
                return false;
            }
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
    pub(crate) fn attach_button(&self, seat: &Seat, live: bool, cx: &mut Context<Self>) -> Button {
        let seat = seat.clone();
        Button::new("attach")
            .ghost()
            .small()
            .icon(icon("plus"))
            .tooltip("Attach files")
            .disabled(!live)
            .on_click(cx.listener(move |app, _, window, cx| {
                let Some(to) = app.seat_to(&seat) else {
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
                        this.update_at(cx, |app, window, cx| {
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
            bytes: None,
            disk: None,
            state: State::Uploading,
        });
        cx.notify();
        self.read_chip(key, None, window, cx, read);
    }

    /// Attach a picture that Bunshn took for the user, like one that is pasted.
    pub(crate) fn attach_png(
        &mut self,
        to: &MessageTo,
        name: String,
        png: Vec<u8>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.attach(to, name.clone(), window, cx, move || Ok((name, png)));
    }

    /// Get a chip's bytes off the window's thread, keep them on the disk unless they are there
    /// already (`disk`), and upload them.
    fn read_chip<N: Into<String> + Send + 'static>(
        &mut self,
        key: u64,
        disk: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
        read: impl FnOnce() -> Result<(N, Vec<u8>), String> + Send + 'static,
    ) {
        let store = self.unsent.store.clone();
        let read = cx.background_executor().spawn(async move {
            let (name, bytes) = read()?;
            if bytes.len() > MAX_ATTACHMENT {
                return Err(too_large());
            }
            let thumb = thumbnail(&bytes);
            let disk = disk.or_else(|| store?.keep(&bytes));
            Ok((name.into(), thumb, bytes, disk))
        });
        cx.spawn_in(window, async move |this, cx| {
            let read = read.await;
            this.update_at(cx, |app, window, cx| {
                let (name, thumb, bytes, disk) = match read {
                    Ok(read) => read,
                    Err(why) => return app.chip_state(key, State::Failed(why), cx),
                };
                app.attached.disk.extend(disk.clone());
                if let Some(chip) = app.chip(key) {
                    (chip.name, chip.size, chip.thumb) = (name, bytes.len() as u64, thumb);
                    (chip.bytes, chip.disk) = (Some(Arc::new(bytes)), disk);
                    app.upload(key, window, cx);
                }
                app.save_unsent(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Give a chip's bytes to the server of its box, at the next connect if there is none now.
    fn upload(&mut self, key: u64, window: &mut Window, cx: &mut Context<Self>) {
        // Removed, or moved to another box, meanwhile.
        let Some(to) = self.box_of_chip(key) else {
            return;
        };
        let env = self.unsent_env(&to).filter(|e| e.connected());
        let env = env.map(|e| e.cfg.id.clone());
        let Some(chip) = self.chip(key) else {
            return;
        };
        let disk = chip.disk.clone();
        if let (Some(_), None, Some(id)) = (&env, &chip.bytes, disk.clone()) {
            // Of the last run.
            chip.state = State::Uploading;
            let (name, store) = (chip.name.clone(), self.unsent.store.clone());
            let read = move || {
                let bytes = store.and_then(|s| s.read(&id).ok());
                Ok((name, bytes.ok_or("Attach it again: it could not be read")?))
            };
            return self.read_chip(key, disk, window, cx, read);
        }
        let (Some(env), Some(bytes)) = (env, chip.bytes.clone()) else {
            return self.chip_state(key, State::Waiting, cx);
        };
        chip.state = State::Uploading;
        let upload = Request::Upload {
            to,
            name: chip.name.clone(),
            bytes: bytes.to_vec(),
        };
        self.request_to(&env, upload, window, cx, move |app, reply, _, cx| {
            let state = match reply {
                Some(Ok(Response::Uploaded(id))) => State::At(FileAt::Upload(id)),
                Some(Err(why)) => State::Failed(why),
                // The connection went.
                _ => State::Waiting,
            };
            app.chip_state(key, state, cx);
        });
        cx.notify();
    }

    /// A file that the last run had not given to a server.
    pub(crate) fn load_file(&mut self, f: here::File) {
        self.attached.next += 1;
        self.attached.disk.insert(f.id.clone());
        self.attached.boxes.entry(f.to).or_default().push(Chip {
            key: self.attached.next,
            name: f.name,
            size: f.size,
            thumb: None,
            bytes: None,
            disk: Some(f.id),
            state: State::Waiting,
        });
    }

    /// The files in a box that are on this computer's disk and at no server.
    pub(crate) fn files_here(&self, to: &MessageTo, env: &str) -> Vec<here::File> {
        let missing = |c: &&Chip| !matches!(c.state, State::At(_));
        let file = |c: &Chip| {
            Some(here::File {
                env: env.to_owned(),
                to: to.clone(),
                name: c.name.clone(),
                size: c.size,
                id: c.disk.clone()?,
            })
        };
        let chips = self.chips(to).iter().filter(missing);
        chips.filter_map(file).collect()
    }

    /// The server of `to` has a file now, but has not said yet that its text names it.
    pub(crate) fn just_uploaded(&self, to: &MessageTo) -> bool {
        let new = |c: &Chip| c.disk.is_some() && matches!(c.state, State::At(_));
        self.chips(to).iter().any(new)
    }

    /// The box of `to` is as its server has it.
    pub(crate) fn text_arrived(&mut self, to: &MessageTo) {
        let chips = self.attached.boxes.get_mut(to).into_iter().flatten();
        for c in chips.filter(|c| matches!(c.state, State::At(_))) {
            c.disk = None;
        }
    }

    /// The files on the disk that `list` does not name any more: to be deleted.
    pub(crate) fn files_gone(&mut self, list: &[here::File]) -> Vec<String> {
        let disk = &mut self.attached.disk;
        let gone = |id: &String| !list.iter().any(|f| f.id == *id);
        disk.extract_if(gone).collect()
    }

    /// What waits in the box of a thread that is gone.
    pub(crate) fn drop_files(&mut self, to: &MessageTo) {
        self.attached.boxes.remove(to);
    }

    /// A server is connected: give it what waits for it.
    pub(crate) fn upload_waiting(
        &mut self,
        env: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let its = |to: &MessageTo| self.unsent_env(to).is_some_and(|e| e.cfg.id == env);
        let boxes = self.attached.boxes.iter().filter(|(to, _)| its(to));
        let waiting = |c: &&Chip| matches!(c.state, State::Waiting);
        let keys: Vec<u64> = boxes
            .flat_map(|(_, chips)| chips.iter().filter(waiting).map(|c| c.key))
            .collect();
        for key in keys {
            self.upload(key, window, cx);
        }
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
        let Some(chip) = self.chip(key) else {
            return;
        };
        chip.state = state;
        if let State::At(at) = &chip.state {
            let (at, thumb) = (thumb_key(at).to_owned(), chip.thumb.clone());
            chip.bytes = None;
            if thumb.is_some() {
                self.attached.thumbs.insert(at, thumb);
            }
            self.save_unsent(cx);
        }
        cx.notify();
    }

    /// What the server has of the files in a box.
    pub(crate) fn files(&self, to: &MessageTo) -> Vec<UnsentFile> {
        self.chips(to).iter().filter_map(Chip::file).collect()
    }

    /// The box of `to` has these files now. Those still on their way stay too.
    pub(crate) fn put_files(&mut self, to: &MessageTo, files: Vec<UnsentFile>) {
        let old = self.attached.boxes.remove(to).unwrap_or_default();
        let chips = chips_for(old, files, &mut self.attached.next);
        if !chips.is_empty() {
            self.attached.boxes.insert(to.clone(), chips);
        }
    }

    /// The boxes with files.
    pub(crate) fn boxes_with_files(&self) -> impl Iterator<Item = &MessageTo> {
        self.attached.boxes.keys()
    }

    /// How many files would be lost with this app: no server has them, and the next start would not
    /// find them on this computer's disk.
    pub(crate) fn files_only_here(&self) -> usize {
        let busy = |c: &Chip| matches!(c.state, State::Uploading | State::Waiting);
        let store = self.unsent.store.as_ref();
        let safe = |c: &Chip| {
            let id = c.disk.as_ref();
            store.zip(id).is_some_and(|(store, id)| store.is_safe(id))
        };
        let only_here = |c: &&Chip| busy(c) && !safe(c);
        let chips = self.attached.boxes.values().flatten();
        chips.filter(only_here).count()
    }

    pub(crate) fn detach(&mut self, to: &MessageTo, key: u64, cx: &mut Context<Self>) {
        if let Some(chips) = self.attached.boxes.get_mut(to) {
            chips.retain(|c| c.key != key);
            self.save_unsent(cx);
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
        let busy = |c: &Chip| matches!(c.state, State::Uploading | State::Waiting);
        self.chips(to).iter().any(busy)
    }

    /// Why the box of `to` cannot be sent yet. An upload in progress only makes it wait.
    pub(crate) fn attach_blocks(&self, to: &MessageTo, window: &mut Window, cx: &mut App) -> bool {
        let failed = |c: &Chip| matches!(c.state, State::Failed(_));
        if self.chips(to).iter().any(failed) {
            notice("Remove the file that failed first".into(), window, cx);
            return true;
        }
        if self.chips(to).len() > MAX_ATTACHMENTS {
            let text = format!("A message takes at most {MAX_ATTACHMENTS} files: remove some");
            notice(text, window, cx);
            return true;
        }
        self.upload_blocks(to)
    }

    /// An upload in progress makes a message wait here. Without a connection it waits with its
    /// files instead, as long as this computer's disk has them.
    pub(crate) fn upload_blocks(&self, to: &MessageTo) -> bool {
        let there = self.unsent_env(to).is_some_and(|e| e.connected());
        if there || !self.keeps_messages(to) {
            return self.uploading(to);
        }
        let only_in_memory =
            |c: &Chip| matches!(c.state, State::Uploading | State::Waiting) && c.disk.is_none();
        self.chips(to).iter().any(only_in_memory)
    }

    /// The box's text goes to another one: its files too. If that is on another server, they are
    /// fetched from the one that has them.
    pub(crate) fn move_attached(
        &mut self,
        from: &MessageTo,
        to: &MessageTo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let env = |to| self.unsent_env(to).map(|e| e.cfg.id.clone());
        let (old, new) = (env(from), env(to));
        let mut moved = self.attached.boxes.remove(from).unwrap_or_default();
        let (mut fetch, mut again) = (Vec::new(), Vec::new());
        if old != new {
            for c in &mut moved {
                if let State::At(at) = &c.state {
                    fetch.push((c.key, at.clone()));
                    (c.state, c.disk) = (State::Uploading, None);
                } else if c.bytes.is_some() || c.disk.is_some() {
                    // The other server's answer is not for it any more.
                    self.attached.next += 1;
                    c.key = self.attached.next;
                    again.push(c.key);
                }
            }
        }
        if !moved.is_empty() {
            let chips = self.attached.boxes.entry(to.clone()).or_default();
            chips.extend(moved);
        }
        for key in again {
            self.upload(key, window, cx);
        }
        for (key, at) in fetch {
            let stays = || State::Failed("Attach it again: another computer".into());
            let connected = |id: &&String| self.env(id).is_some_and(|e| e.connected());
            let Some(old) = old.as_ref().filter(connected) else {
                self.chip_state(key, stays(), cx);
                continue;
            };
            let to = from.clone();
            let read = Request::ReadAttached { to, at };
            self.request_to(old, read, window, cx, move |app, reply, window, cx| {
                let Some(Ok(Response::Image(bytes))) = reply else {
                    return app.chip_state(key, stays(), cx);
                };
                if let Some(name) = app.chip(key).map(|c| c.name.clone()) {
                    app.read_chip(key, None, window, cx, move || Ok((name, bytes)));
                }
            });
        }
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
                State::Waiting => ("waiting for the connection…".to_owned(), false),
                State::Failed(why) => (why.clone(), true),
                _ if c.size > 0 => (crate::files::size_label(c.size), false),
                _ => (String::new(), false),
            };
            let kept = match &c.state {
                State::At(at) => self.attached.thumbs.get(thumb_key(at)).cloned().flatten(),
                _ => None,
            };
            let thumb = c.thumb.clone().or(kept);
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
                .map(|d| match thumb {
                    Some(t) => d.child(
                        img(t)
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
                            app.detach(&to, key, cx);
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

    /// Shows a picture of a sent message large. Here is only a small copy, so the server is asked.
    fn open_sent(
        &mut self,
        thread: &ThreadId,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source = Source::Sent(thread.clone(), path.to_owned());
        self.show_picture(source.clone(), window, cx);
        let ready = self.linked_images.read(cx).state(&source);
        if matches!(ready, Some(linked_image::State::Ready { .. })) {
            return;
        }
        let read = Request::ReadImage {
            thread_id: thread.clone(),
            path: path.to_owned(),
        };
        let (tell, bytes) = async_channel::bounded(1);
        self.request_in(read, window, cx, move |_, reply, _, _| {
            let bytes = match reply {
                Some(Ok(Response::Image(bytes))) => Ok(bytes),
                Some(Err(e)) => Err(anyhow::anyhow!(e)),
                // Without a word it says that the connection went.
                _ => return,
            };
            let _ = tell.try_send(bytes);
        });
        linked_image::load_sent(&self.linked_images, source, bytes, cx);
    }

    #[cfg(test)]
    pub(crate) fn thumb_for_test(&mut self, path: &str) {
        let mut png = Cursor::new(Vec::new());
        let dot = image::DynamicImage::new_rgb8(120, 80);
        dot.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let thumb = thumbnail(png.get_ref());
        self.attached.thumbs.insert(path.to_owned(), thumb);
    }

    /// The files a sent message names: thumbnails of images, names of the rest.
    pub(crate) fn render_sent_files(
        &self,
        thread: &ThreadId,
        paths: &[&str],
        cx: &mut Context<Self>,
    ) -> Div {
        let pal = palette(cx);
        let file = |path: &&str| {
            let name = SharedString::from(file_name(path).to_owned());
            match self.attached.thumbs.get(*path).cloned().flatten() {
                Some(t) => {
                    let (thread, path) = (thread.clone(), (*path).to_owned());
                    div()
                        .id(SharedString::from(format!("sent-{path}")))
                        .debug_selector(|| "sent".into())
                        .cursor_pointer()
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.open_sent(&thread, &path, window, cx);
                        }))
                        .child(img(t).h(px(96.)).max_w(px(240.)).rounded(px(10.)))
                        .into_any_element()
                }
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

    /// Ask for the thumbnails of the images on screen that are not here: of the messages, and of
    /// what is attached to the next one.
    pub(crate) fn sync_thumbs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panels: Vec<ThreadId> = (self.panes_in_sight(cx).into_iter())
            .filter_map(|k| match k {
                crate::panes::Key::Thread(id) => Some(id),
                crate::panes::Key::Agent(_) => None,
            })
            .collect();
        let kids = panels
            .iter()
            .filter_map(|id| Some((id, self.kids.tl.get(id)?)));
        let open = self.selected.as_ref().map(|id| (id, &self.tl));
        let mut wanted: HashMap<String, Request> = HashMap::new();
        for (id, tl) in open.into_iter().chain(kids) {
            for item in &tl.items {
                let Item::Msg { role, text, .. } = item else {
                    continue;
                };
                for path in thumb_paths(*role, text) {
                    let path = path.to_owned();
                    let thread_id: ThreadId = id.clone();
                    wanted.insert(path.clone(), Request::ReadImage { thread_id, path });
                }
            }
        }
        let panels = panels.into_iter().map(MessageTo::Thread);
        for to in self.unsent.to.clone().into_iter().chain(panels) {
            for c in self.chips(&to) {
                if let State::At(at) = &c.state
                    && c.thumb.is_none()
                    && is_image_name(&c.name)
                {
                    let (key, at) = (thumb_key(at).to_owned(), at.clone());
                    let to = to.clone();
                    wanted.insert(key, Request::ReadAttached { to, at });
                }
            }
        }
        wanted.retain(|key, _| !self.attached.thumbs.contains_key(key));
        if wanted.is_empty() || !self.connected() {
            return;
        }
        for (key, req) in wanted {
            self.attached.thumbs.insert(key.clone(), None);
            self.request_in(req, window, cx, move |app, reply, window, cx| {
                let bytes = match reply {
                    Some(Ok(Response::Image(bytes))) => bytes,
                    Some(_) => return,
                    None => {
                        // The connection went: again at the next one.
                        app.attached.thumbs.remove(&key);
                        return;
                    }
                };
                let small = cx
                    .background_executor()
                    .spawn(async move { thumbnail(&bytes) });
                cx.spawn_in(window, async move |this, cx| {
                    let thumb = small.await;
                    this.update(cx, |app, cx| {
                        app.attached.thumbs.insert(key, thumb);
                        // The row is taller with the picture.
                        app.tl_list.remeasure();
                        for p in &app.kids.panes.open {
                            p.list.remeasure();
                        }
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

    #[core::prelude::v1::test]
    fn a_change_from_elsewhere_keeps_what_is_still_uploading() {
        let file = |id: &str| UnsentFile {
            at: FileAt::Upload(id.into()),
            name: format!("{id}.txt"),
            size: 1,
        };
        let mut next = 0;
        let mut chips = chips_for(Vec::new(), vec![file("a"), file("b")], &mut next);
        let mut coming = Chip::of(9, file("c"));
        coming.state = State::Uploading;
        chips.push(coming);
        let b = chips[1].key;
        let chips = chips_for(chips, vec![file("b"), file("d"), file("d")], &mut next);
        let names: Vec<_> = chips.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["b.txt", "d.txt", "c.txt"]);
        assert_eq!(chips[0].key, b);
        let files: Vec<_> = chips.iter().filter_map(Chip::file).collect();
        assert_eq!(files, [file("b"), file("d")]);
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
