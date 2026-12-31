//! Load and display images linked from chat.

use std::{
    collections::{HashSet, VecDeque},
    io::{Cursor, Read as _},
    path::{Component, Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, anyhow, ensure};
use futures_lite::AsyncReadExt as _;
use gpui_kit::component::{
    Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    notification::Notification,
    text::{TextView, TextViewState},
    tooltip::Tooltip,
};
use gpui_kit::*;
use image::{Frame, ImageDecoder as _, ImageEncoder as _, ImageFormat, ImageReader, Limits};
use percent_encoding::percent_decode_str;
use url::Url;

use bunshn_protocol::ThreadId;
use bunshn_update::system_program;

use crate::{
    BunshnApp, image_view::ImageView, settings::PanelTab, sidebar::icon, theme, viewer::Shows,
};

const CACHE_SIZE: usize = 18;
const CACHE_BYTES: usize = 128 * 1024 * 1024;
const GALLERY_LOADS: usize = 2;
const FILE_FRESHNESS: Duration = Duration::from_secs(2);
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_EDGE: u32 = 8192;
const MAX_PIXELS: u64 = 16 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) enum Source {
    Web(Url),
    File {
        root: PathBuf,
        path: PathBuf,
    },
    /// Sent with a message: its server has it, at this path.
    Sent(ThreadId, String),
}

fn supported(format: ImageFormat) -> bool {
    matches!(
        format,
        ImageFormat::Png
            | ImageFormat::Jpeg
            | ImageFormat::Gif
            | ImageFormat::WebP
            | ImageFormat::Bmp
            | ImageFormat::Tiff
            | ImageFormat::Ico
    )
}

fn image_path(path: &Path) -> bool {
    path.extension()
        .and_then(ImageFormat::from_extension)
        .is_some_and(supported)
}

/// The path a link names, if it is not a web page.
fn local_path(link: &str) -> Option<PathBuf> {
    let uri = Url::parse(link).ok();
    if let Some(url) = uri.as_ref().filter(|url| url.scheme() == "file") {
        return url.to_file_path().ok();
    }
    let path = link.split(['#', '?']).next()?;
    let decoded = percent_decode_str(path).decode_utf8().ok()?;
    let path = decoded.as_ref();
    // Some harnesses put a leading slash on Markdown links to Windows drives.
    #[cfg(windows)]
    let path = match path.as_bytes() {
        [b'/', drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic() => &path[1..],
        _ => path,
    };
    let path = PathBuf::from(path);
    (uri.is_none() || path.is_absolute()).then_some(path)
}

/// The workspace file a link names (`src/a.rs:12`, `C:/project/src/a.rs#L12`): its path inside
/// `root` and its line, from 0.
fn workspace_file(link: &str, root: Option<&Path>) -> Option<(String, u32)> {
    let mut path = link;
    let mut line = None;
    if let Some((file, at)) = link.split_once("#L") {
        path = file;
        line = at.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok();
    }
    // `:line` or `:line:column`.
    while let Some((file, at)) = path.rsplit_once(':')
        && let Ok(n) = at.parse::<u32>()
    {
        (path, line) = (file, Some(n));
    }
    // Before the check: off Windows `\\host\a` is a file name, and would turn into `//host/a` after it.
    let path = PathBuf::from(local_path(path)?.to_str()?.replace('\\', "/"));
    let path = workspace_relative(root?, &path)?.to_str()?;
    (!path.is_empty()).then(|| {
        let line = line.unwrap_or(1).saturating_sub(1);
        (path.to_owned(), line)
    })
}

/// [`workspace_file`] for a full path into one of the project's other `folders`.
fn folder_file(link: &str, folders: &[String]) -> Option<(String, u32)> {
    local_path(link)?.is_absolute().then_some(())?;
    folders.iter().find_map(|f| {
        let (path, line) = workspace_file(link, Some(Path::new(f)))?;
        Some((format!("{f}/{path}"), line))
    })
}

/// A link of a file in `folder` as the workspace's root sees it: `../a.md` in `docs/x` is
/// `docs/a.md`, and `/a.md` is the root's own, as on GitHub. Other links stay as they are.
pub(crate) fn from_root(link: &str, folder: &str) -> String {
    if link.starts_with('#') || Url::parse(link).is_ok() {
        return link.to_owned();
    }
    let at = link.find(['#', '?']).unwrap_or(link.len());
    let (path, rest) = link.split_at(at);
    let mut parts: Vec<&str> = match path.strip_prefix('/') {
        Some(_) => Vec::new(),
        None => folder.split('/').filter(|p| !p.is_empty()).collect(),
    };
    for part in path.split('/').filter(|p| !p.is_empty() && *p != ".") {
        // Above the root it keeps its `..`, which nothing here opens.
        if part == ".." && parts.last().is_some_and(|p| *p != "..") {
            parts.pop();
        } else {
            parts.push(part);
        }
    }
    parts.join("/") + rest
}

/// Opens `link` in the browser if it is a web page, else says false. The system would run a
/// program or script it is handed, and links come from agents' replies and from servers.
pub(crate) fn open_web(link: &str, cx: &App) -> bool {
    let url = Url::parse(link).ok();
    let url = url.filter(|url| matches!(url.scheme(), "http" | "https"));
    if let Some(url) = &url {
        cx.open_url(url.as_str());
    }
    url.is_some()
}

/// Is the picture at `link` drawn in the text that holds it, without a click?
pub(crate) fn drawn(link: &str, root: Option<&Path>) -> bool {
    Source::from_link(link, root).is_some_and(|source| !source.requires_click())
}

impl Source {
    pub(crate) fn from_link(link: &str, root: Option<&Path>) -> Option<Self> {
        let uri = Url::parse(link).ok();
        if let Some(url) = &uri
            && matches!(url.scheme(), "http" | "https")
        {
            let path = percent_decode_str(url.path()).decode_utf8().ok()?;
            // GitHub image attachments use an ID in place of a filename.
            let attachment = match url.host_str() {
                Some("github.com") => path.starts_with("/user-attachments/assets/"),
                Some("user-images.githubusercontent.com") => true,
                _ => false,
            };
            let image_query = url.query_pairs().any(|(key, value)| {
                key == "format"
                    && ImageFormat::from_extension(value.as_ref()).is_some_and(supported)
            });
            if url.username().is_empty()
                && url.password().is_none()
                && (image_path(Path::new(path.as_ref())) || attachment || image_query)
            {
                let mut url = url.clone();
                url.set_fragment(None);
                return Some(Self::Web(url));
            }
            return None;
        }

        let root = root?.to_path_buf();
        let path = local_path(link)?;
        image_path(&path).then_some(Self::File { root, path })
    }

    pub(crate) fn requires_click(&self) -> bool {
        match self {
            Self::Web(_) | Self::Sent(..) => true,
            Self::File { root, path } => {
                path.is_absolute() && workspace_relative(root, path).is_none()
            }
        }
    }

    pub(crate) fn location(&self) -> String {
        match self {
            Self::Web(url) => url.origin().ascii_serialization(),
            Self::File { path, .. } => path.display().to_string(),
            Self::Sent(_, path) => path.clone(),
        }
    }

    pub(crate) fn original_action(&self) -> Option<&'static str> {
        match self {
            Self::Web(_) => Some("Open original link"),
            Self::File { path, .. } if path.is_absolute() => check_absolute_image_path(path)
                .is_ok()
                .then_some("Show in folder"),
            Self::File { root, path } => workspace_relative(root, path).map(|_| "Show in folder"),
            Self::Sent(..) => None,
        }
    }

    pub(crate) fn open_original(&self, window: &mut Window, cx: &mut App) {
        match self {
            Self::Sent(..) => {}
            Self::Web(url) => cx.open_url(url.as_str()),
            Self::File { root, path } => {
                let (root, path) = (root.clone(), path.clone());
                window
                    .spawn(cx, async move |cx| {
                        let result =
                            smol::unblock(move || local_image_path(&root, &path, true)).await;
                        let _ = cx.update(|window, cx| match result {
                            Ok(path) => {
                                #[cfg(windows)]
                                let path = explorer_image_path(path);
                                cx.reveal_path(&path);
                            }
                            Err(error) => window.push_notification(
                                Notification::error(format!("Could not open image: {error}")),
                                cx,
                            ),
                        });
                    })
                    .detach();
            }
        }
    }

    fn filename(&self, format: ImageFormat) -> String {
        let name = match self {
            Self::Web(url) => url
                .path_segments()
                .and_then(|mut parts| parts.next_back())
                .and_then(|name| percent_decode_str(name).decode_utf8().ok()),
            Self::File { path, .. } => path.file_name().map(|name| name.to_string_lossy()),
            // Either system's path.
            Self::Sent(_, path) => path.rsplit(['/', '\\']).next().map(Into::into),
        };
        let name: String = name
            .as_deref()
            .unwrap_or("image")
            .chars()
            .take(120)
            .map(|c| match c {
                c if c.is_control() => '_',
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
                c => c,
            })
            .collect();
        let name = name.trim_matches(['.', ' ']);
        let name = if name.is_empty() { "image" } else { name };
        if Path::new(name)
            .extension()
            .and_then(ImageFormat::from_extension)
            == Some(format)
        {
            name.to_owned()
        } else {
            format!("{name}.{}", format.extensions_str()[0])
        }
    }
}

fn workspace_relative<'a>(root: &Path, path: &'a Path) -> Option<&'a Path> {
    let relative = if path.is_absolute() {
        path.strip_prefix(root).ok()?
    } else {
        path
    };
    relative
        .components()
        .all(|part| match part {
            Component::Normal(name) => !name.eq_ignore_ascii_case(".git"),
            Component::CurDir => true,
            _ => false,
        })
        .then_some(relative)
}

fn check_absolute_image_path(path: &Path) -> Result<()> {
    ensure!(
        !path.components().any(
            |part| matches!(part, Component::Normal(name) if name.eq_ignore_ascii_case(".git")),
        ),
        "Image link points into .git"
    );
    #[cfg(windows)]
    ensure!(
        matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_))),
        "Image link must point to a local drive",
    );
    Ok(())
}

fn local_image_path(root: &Path, path: &Path, clicked: bool) -> Result<PathBuf> {
    if path.is_absolute() && clicked {
        check_absolute_image_path(path)?;
        let path = path.canonicalize().context("Image file is unavailable")?;
        check_absolute_image_path(&path)?;
        return Ok(path);
    }
    let relative = workspace_relative(root, path).context("Image link is outside the workspace")?;
    let root = root
        .canonicalize()
        .context("Workspace folder is unavailable")?;
    let full = root
        .join(relative)
        .canonicalize()
        .context("Image file is unavailable")?;
    ensure!(
        workspace_relative(&root, &full).is_some(),
        "Image link is outside the workspace"
    );
    Ok(full)
}

#[cfg(windows)]
fn explorer_image_path(path: PathBuf) -> PathBuf {
    let mut parts = path.components();
    if let Some(Component::Prefix(prefix)) = parts.next()
        && let std::path::Prefix::VerbatimDisk(drive) = prefix.kind()
    {
        // Explorer's shell parser expects an ordinary drive path.
        let mut explorer_path = PathBuf::from(format!("{}:", char::from(drive)));
        explorer_path.push(parts.as_path());
        return explorer_path;
    }
    path
}

fn read_workspace_image(root: &Path, path: &Path, clicked: bool) -> Result<Vec<u8>> {
    let full = local_image_path(root, path, clicked)?;
    ensure!(full.is_file(), "Image link must point to a file");
    let mut bytes = Vec::new();
    std::fs::File::open(full)?
        .take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX_BYTES, "Image is larger than 16 MiB");
    Ok(bytes)
}

#[allow(clippy::disallowed_methods)]
async fn download(url: &Url) -> Result<Vec<u8>> {
    // Bunshn already uses the system curl for downloads. Read at most one byte past our limit
    // so the limit also applies when the server sends a response without a content length.
    let program = system_program("curl")?;
    let mut curl = smol::process::Command::new(&program);
    curl.current_dir(program.parent().expect("system curl directory"));
    curl.args([
        "-q",
        "--globoff",
        "--fail",
        "--silent",
        "--location",
        "--max-redirs",
        "5",
        "--proto",
        "=http,https",
        "--proto-redir",
        "=http,https",
        "--connect-timeout",
        "5",
        "--max-time",
        "15",
        "--max-filesize",
    ])
    .arg(MAX_BYTES.to_string())
    .args(["--", url.as_str()])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .kill_on_drop(true);
    #[cfg(windows)]
    {
        use smol::process::windows::CommandExt as _;
        curl.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let mut child = curl
        .spawn()
        .context("Could not run curl to load the image")?;
    let mut bytes = Vec::new();
    child
        .stdout
        .take()
        .expect("piped curl stdout")
        .take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .await?;
    ensure!(bytes.len() <= MAX_BYTES, "Image is larger than 16 MiB");
    let status = child.status().await?;
    if status.code() == Some(63) {
        return Err(anyhow!("Image is larger than 16 MiB"));
    }
    ensure!(status.success(), "Could not download the image ({status})");
    Ok(bytes)
}

pub(crate) struct LinkedImage {
    name: String,
    bytes: Vec<u8>,
    pub(crate) rendered: Arc<RenderImage>,
}

impl LinkedImage {
    fn save(&self, path: &Path) -> std::io::Result<()> {
        std::fs::write(path, &self.bytes)
    }
}

fn decode(source: &Source, bytes: Vec<u8>) -> Result<LinkedImage> {
    ensure!(bytes.len() <= MAX_BYTES, "Image is larger than 16 MiB");
    let format = image::guess_format(&bytes).context("Link did not return a supported image")?;
    ensure!(supported(format), "Unsupported image format");
    let name = source.filename(format);
    let mut reader = ImageReader::with_format(Cursor::new(&bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_EDGE);
    limits.max_image_height = Some(MAX_EDGE);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().context("Could not read the image")?;
    let (width, height) = decoder.dimensions();
    ensure!(
        (1..=MAX_EDGE).contains(&width)
            && (1..=MAX_EDGE).contains(&height)
            && u64::from(width) * u64::from(height) <= MAX_PIXELS,
        "Image dimensions are too large"
    );
    let orientation = decoder
        .orientation()
        .context("Could not read the image orientation")?;
    let mut image =
        image::DynamicImage::from_decoder(decoder).context("Could not decode the image")?;
    image.apply_orientation(orientation);
    let mut pixels = image.into_rgba8();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2); // GPUI expects BGRA.
    }
    let rendered = Arc::new(RenderImage::new([Frame::new(pixels)]));
    Ok(LinkedImage {
        name,
        bytes,
        rendered,
    })
}

fn clipboard_png(image: &RenderImage) -> Result<Image> {
    let size = image.size(0);
    let mut pixels = image.as_bytes(0).context("Image has no pixels")?.to_vec();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2); // The PNG encoder expects RGBA.
    }
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes).write_image(
        &pixels,
        size.width.0 as u32,
        size.height.0 as u32,
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(Image::from_bytes(gpui_kit::ImageFormat::Png, bytes))
}

/// Take a picture nothing will draw again out of the graphics memory. Not at once: GPUI passes
/// over the window that is just being updated.
pub(crate) fn free(image: Arc<RenderImage>, cx: &mut App) {
    cx.defer(move |cx| cx.drop_image(image, None));
}

pub(crate) enum State {
    Loading {
        _task: Task<()>,
    },
    Ready {
        image: Arc<LinkedImage>,
        loaded_at: Instant,
        refresh: Option<Task<()>>,
    },
    Failed(SharedString),
}

impl State {
    fn free(self, cx: &mut App) {
        if let Self::Ready { image, .. } = self {
            free(image.rendered.clone(), cx);
        }
    }
}

#[derive(Default)]
pub(crate) struct Cache {
    entries: VecDeque<(Source, State)>,
    pinned: Option<Source>,
    visible: HashSet<Source>,
}

impl Cache {
    /// An empty picture of this size, as if loaded.
    #[cfg(test)]
    pub(crate) fn put(&mut self, source: Source, w: u32, h: u32) {
        let pixels = image::RgbaImage::new(w, h);
        let image = Arc::new(LinkedImage {
            name: "a.png".into(),
            bytes: Vec::new(),
            rendered: Arc::new(RenderImage::new([Frame::new(pixels)])),
        });
        let state = State::Ready {
            image,
            loaded_at: Instant::now(),
            refresh: None,
        };
        self.entries.push_back((source, state));
    }

    pub(crate) fn pin(&mut self, source: Option<Source>) {
        self.pinned = source;
    }

    pub(crate) fn state(&self, source: &Source) -> Option<&State> {
        self.entries
            .iter()
            .find(|(key, _)| key == source)
            .map(|(_, state)| state)
    }

    fn has_room(&self) -> bool {
        let bytes: usize = self
            .entries
            .iter()
            .filter_map(|(_, state)| match state {
                State::Ready { image, .. } => {
                    Some(image.bytes.len() + image.rendered.as_bytes(0).map_or(0, <[u8]>::len))
                }
                _ => None,
            })
            .sum();
        self.entries.len() < CACHE_SIZE && bytes < CACHE_BYTES
    }

    fn loading(&self) -> usize {
        self.entries
            .iter()
            .filter(|(_, state)| {
                matches!(
                    state,
                    State::Loading { .. }
                        | State::Ready {
                            refresh: Some(_),
                            ..
                        }
                )
            })
            .count()
    }
}

pub(crate) fn show_gallery(cache: &Entity<Cache>, sources: Vec<Source>, cx: &mut App) {
    let before = cache.update(cx, |cache, _| {
        std::mem::replace(&mut cache.visible, sources.iter().cloned().collect())
    });
    for source in sources {
        if cache.read(cx).loading() >= GALLERY_LOADS {
            break;
        }
        let state = cache.read(cx).state(&source);
        if state.is_none() || (!before.contains(&source) && needs_load(&source, state, false)) {
            load_image(cache, source, false, true, cx);
        }
    }
}

fn needs_load(source: &Source, state: Option<&State>, clicked: bool) -> bool {
    if !clicked && source.requires_click() {
        return false;
    }
    match state {
        None => true,
        Some(State::Ready {
            loaded_at, refresh, ..
        }) => {
            // Agents often overwrite the same screenshot between messages.
            refresh.is_none()
                && matches!(source, Source::File { .. })
                && (clicked || loaded_at.elapsed() >= FILE_FRESHNESS)
        }
        Some(State::Failed(_)) => clicked,
        Some(State::Loading { .. }) => false,
    }
}

pub(crate) fn load(cache: &Entity<Cache>, source: Source, clicked: bool, cx: &mut App) {
    load_image(cache, source, clicked, false, cx);
}

/// Load a picture that comes from its server as `bytes`.
pub(crate) fn load_sent(
    cache: &Entity<Cache>,
    source: Source,
    bytes: async_channel::Receiver<Result<Vec<u8>>>,
    cx: &mut App,
) {
    let bytes = async move { bytes.recv().await.unwrap_or_else(|_| Err(gone())) };
    load_from(cache, source, true, false, bytes, cx);
}

fn gone() -> anyhow::Error {
    anyhow!("Not connected to the server")
}

fn load_image(cache: &Entity<Cache>, source: Source, clicked: bool, gallery: bool, cx: &mut App) {
    let from = source.clone();
    let bytes = async move {
        match from {
            Source::Web(url) => download(&url).await,
            Source::File { root, path } => {
                smol::unblock(move || read_workspace_image(&root, &path, clicked)).await
            }
            Source::Sent(..) => Err(gone()),
        }
    };
    load_from(cache, source, clicked, gallery, bytes, cx);
}

fn load_from(
    cache: &Entity<Cache>,
    source: Source,
    clicked: bool,
    gallery: bool,
    bytes: impl Future<Output = Result<Vec<u8>>> + 'static,
    cx: &mut App,
) {
    if !clicked && source.requires_click() {
        return;
    }
    cache.update(cx, |cache, cx| {
        let previous = if let Some(i) = cache.entries.iter().position(|(key, _)| *key == source) {
            let entry = cache.entries.remove(i).expect("cached image");
            if !needs_load(&source, Some(&entry.1), clicked) {
                cache.entries.push_back(entry);
                return;
            }
            Some(entry.1)
        } else {
            None
        };
        let refreshing = matches!(previous, Some(State::Ready { .. }));
        while !refreshing && !cache.has_room() {
            let available = cache.entries.iter().position(|(key, _)| {
                Some(key) != cache.pinned.as_ref() && !cache.visible.contains(key)
            });
            let victim = if gallery {
                available
            } else {
                available.or_else(|| {
                    cache
                        .entries
                        .iter()
                        .position(|(key, _)| Some(key) != cache.pinned.as_ref())
                })
            };
            let Some(victim) = victim else { return };
            if let Some((_, state)) = cache.entries.remove(victim) {
                state.free(cx);
            }
        }

        let key = source.clone();
        let task = cx.spawn(async move |this, cx| {
            let loaded = match bytes.await {
                Ok(bytes) => {
                    let source = key.clone();
                    smol::unblock(move || decode(&source, bytes)).await
                }
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |cache, cx| {
                if let Some((_, state)) =
                    cache.entries.iter_mut().find(|(source, _)| *source == key)
                {
                    let new = match loaded {
                        Ok(image) => State::Ready {
                            image: Arc::new(image),
                            loaded_at: Instant::now(),
                            refresh: None,
                        },
                        Err(error) => State::Failed(error.to_string().into()),
                    };
                    std::mem::replace(state, new).free(cx);
                    cx.notify();
                }
            });
        });
        let state = match previous {
            // Keep rendering the current image while its replacement loads.
            Some(State::Ready {
                image, loaded_at, ..
            }) => State::Ready {
                image,
                loaded_at,
                refresh: Some(task),
            },
            _ => State::Loading { _task: task },
        };
        cache.entries.push_back((source, state));
        if !refreshing {
            cx.notify();
        }
    });
}

struct ImageTooltip {
    cache: Entity<Cache>,
    source: Source,
}

impl Render for ImageTooltip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = theme::palette(cx);
        if needs_load(&self.source, self.cache.read(cx).state(&self.source), false) {
            let cache = self.cache.clone();
            let source = self.source.clone();
            window.defer(cx, move |_, cx| load(&cache, source, false, cx));
        }
        div()
            .max_w(px(250.))
            .p(px(8.))
            .bg(pal.popover)
            .border_1()
            .border_color(pal.border)
            .rounded(px(8.))
            .shadow_md()
            .text_size(px(theme::text::SM))
            .text_color(pal.foreground)
            .child(match self.cache.read(cx).state(&self.source) {
                Some(State::Ready { image, .. }) => {
                    let image = image.rendered.clone();
                    let size = image.size(0);
                    let (w, h) = (size.width.0 as f32, size.height.0 as f32);
                    let scale = (232. / w).min(172. / h).min(1.);
                    img(ImageSource::Render(image))
                        .w(px(w * scale))
                        .h(px(h * scale))
                        .into_any_element()
                }
                Some(State::Failed(error)) => div().child(error.clone()).into_any_element(),
                None if self.source.requires_click() => div()
                    .child("Click to load image")
                    .child(
                        div()
                            .truncate()
                            .text_color(pal.muted_fg)
                            .child(self.source.location()),
                    )
                    .into_any_element(),
                _ => div().child("Loading image…").into_any_element(),
            })
    }
}

impl BunshnApp {
    pub(crate) fn image_workspace(&self) -> Option<PathBuf> {
        let thread = self.selected_thread()?;
        if !matches!(
            self.env_of_project(&thread.project_id).cfg.kind,
            crate::env::Kind::Local
        ) {
            return None;
        }
        match &thread.workspace {
            bunshn_protocol::Workspace::Worktree { path, .. }
            | bunshn_protocol::Workspace::Folder { path } => Some(PathBuf::from(path)),
            bunshn_protocol::Workspace::Main => self
                .projects
                .iter()
                .find(|project| project.id == thread.project_id)
                .map(|project| PathBuf::from(&project.path)),
        }
    }

    /// The key of a text of the open chat in `TimelineState::md`.
    fn md_key(&self, id: &str) -> SharedString {
        let scope = hash(&(self.selected.as_ref(), self.image_workspace()));
        format!("chat-{scope}-{id}").into()
    }

    /// The text views that draw an agent's message (`rich_text`), each with its Markdown.
    pub(crate) fn message_views<'a>(
        &self,
        id: &str,
        body: &'a str,
    ) -> Vec<(Entity<TextViewState>, &'a str)> {
        use crate::diagram::{Segment, split};
        let segments = split(body);
        let whole = !segments
            .iter()
            .any(|s| matches!(s, Segment::Diagram { .. }));
        let texts: Vec<_> = if whole {
            vec![(id.to_owned(), body)]
        } else {
            let part = |(i, s)| match s {
                Segment::Text(t) => Some((format!("{id}-{i}"), t)),
                Segment::Diagram { .. } => None,
            };
            segments.into_iter().enumerate().filter_map(part).collect()
        };
        let md = self.tl.md.borrow();
        let view = |(id, text): (String, &'a str)| Some((md.get(&self.md_key(&id))?.clone(), text));
        texts.into_iter().filter_map(view).collect()
    }

    pub(crate) fn chat_markdown(
        &self,
        id: &str,
        text: &str,
        // The thread that its shell blocks run in; `None` while it is being written.
        play: Option<&ThreadId>,
        pal: &theme::Palette,
        cx: &mut Context<Self>,
    ) -> TextView {
        // GPUI caches tooltips by URL. A relative path can point to a different file
        // in another workspace.
        let key = self.md_key(id);
        // The parsed text outlives its row, so scrolling back does not parse it again.
        let state = self
            .tl
            .md
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| cx.new(|cx| TextViewState::markdown(text, cx)))
            .clone();
        state.update(cx, |s, cx| s.set_text(text, cx));
        let font = match self.settings.reply_font.as_str() {
            "" => theme::SERIF,
            name => name,
        };
        let view = self.linked(TextView::new(&state), None, pal, cx);
        self.playable(view, play, cx)
            .font_family(SharedString::from(font.to_owned()))
            .plugin(crate::math::Math::inline())
            .plugin(crate::math::Math::block())
    }

    /// `view` in Bunshn's look, with its links and pictures led through Bunshn. `page` is the tool
    /// that shows it and the folder of its file, if it is one: its links start there.
    pub(crate) fn linked(
        &self,
        view: TextView,
        page: Option<(PanelTab, &str)>,
        pal: &theme::Palette,
        cx: &mut Context<Self>,
    ) -> TextView {
        let app = cx.weak_entity();
        let root = self.image_workspace();
        let click_root = root.clone();
        let click_folders = self.thread_folders();
        // Also for a thread on another machine, whose files Bunshn's viewer can show.
        let menu_root = PathBuf::from(self.thread_root());
        let inline_root = root.clone();
        let cache = self.linked_images.clone();
        let inline_cache = cache.clone();
        let tool = page.map(|(tool, _)| tool);
        let folder: Option<Arc<str>> = page.map(|(_, folder)| folder.into());
        let resolve = move |link: &str| match &folder {
            Some(folder) => from_root(link, folder),
            None => link.to_owned(),
        };
        let (click_link, inline_link) = (resolve.clone(), resolve.clone());
        crate::timeline::styled(view, pal)
            .image_source(move |uri| {
                let source = Source::from_link(&inline_link(uri), inline_root.as_deref());
                let cache = inline_cache.clone();
                ImageSource::from(move |window: &mut Window, cx: &mut App| {
                    let source = source.as_ref()?;
                    let images = cache.read(cx);
                    match images.state(source) {
                        Some(State::Ready { image, .. }) => Some(Ok(image.rendered.clone())),
                        None if !source.requires_click() && images.has_room() => {
                            let (cache, source) = (cache.clone(), source.clone());
                            window.defer(cx, move |_, cx| {
                                let images = cache.read(cx);
                                if images.loading() < GALLERY_LOADS && images.has_room() {
                                    load_image(&cache, source, false, true, cx);
                                }
                            });
                            None
                        }
                        _ => None,
                    }
                })
            })
            .on_link_click(move |url, event, window, cx| {
                let open = match event {
                    ClickEvent::Mouse(click) => {
                        matches!(click.up.button, MouseButton::Left | MouseButton::Middle)
                    }
                    ClickEvent::Keyboard(_) => true,
                    ClickEvent::Touch(click) => !click.long_press,
                };
                let url = &click_link(url);
                if let ClickEvent::Mouse(click) = event
                    && click.up.button == MouseButton::Right
                    && let Some((path, line)) = workspace_file(url, Some(&menu_root))
                        .or_else(|| folder_file(url, &click_folders))
                {
                    let place = crate::open_in::Place {
                        path: Some(path),
                        at: Some((line + 1, 1)),
                    };
                    let at = click.up.position;
                    let _ = app.update(cx, |app, cx| app.open_in_menu(place, None, at, window, cx));
                }
                if !open {
                    return;
                }
                if let Some(source) = Source::from_link(url, click_root.as_deref()) {
                    let _ = app.update(cx, |app, cx| app.open_picture(source, window, cx));
                } else if let Some((path, line)) = workspace_file(url, click_root.as_deref())
                    .or_else(|| folder_file(url, &click_folders))
                {
                    let _ = app.update(cx, |app, cx| app.open_file_at(path, line, 0, window, cx));
                } else if let Some((name, tool)) = url.strip_prefix('#').zip(tool) {
                    let _ = app.update(cx, |app, cx| match tool {
                        PanelTab::Scratch => app.scratch_heading(name, cx),
                        _ => app.files_heading(name, cx),
                    });
                } else if !open_web(url, cx) {
                    window.push_notification(
                        Notification::warning("Only web pages and this project's files open here"),
                        cx,
                    );
                }
            })
            .link_tooltip(move |url, window, cx| {
                let url = resolve(url);
                let Some(source) = Source::from_link(&url, root.as_deref()) else {
                    // The words of a link can say anything, so show where it leads.
                    let url: String = url.chars().take(120).collect();
                    return Tooltip::new(url).build(window, cx);
                };
                let cache = cache.clone();
                cx.new(|cx: &mut Context<ImageTooltip>| {
                    cx.observe(&cache, |_, _, cx| cx.notify()).detach();
                    ImageTooltip { cache, source }
                })
                .into()
            })
    }

    /// Shows the picture at `source` large, and loads it: the user clicked it.
    pub(crate) fn open_picture(
        &mut self,
        source: Source,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_picture(source.clone(), window, cx);
        load(&self.linked_images, source, true, cx);
    }

    pub(crate) fn show_picture(
        &mut self,
        source: Source,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cache = self.linked_images.clone();
        let view = cx.new(|_| ImageView::new(cache, source.clone()));
        self.open_large(Shows::Picture(view), window, cx);
        self.linked_images
            .update(cx, |cache, _| cache.pin(Some(source)));
    }

    /// Its name and tools, put in `toolbar`, and the picture.
    pub(crate) fn render_picture(
        &self,
        view: &Entity<ImageView>,
        toolbar: Div,
        cx: &mut Context<Self>,
    ) -> (Div, AnyElement) {
        let pal = theme::palette(cx);
        let source = view.read(cx).source();
        let state = self.linked_images.read(cx).state(source);
        let Some(State::Ready { image, .. }) = state else {
            let body = div()
                .flex()
                .flex_col()
                .items_start()
                .gap_2()
                .flex_1()
                .p_4()
                .text_size(px(theme::text::MD))
                .text_color(pal.muted_fg);
            let body = match state {
                Some(State::Failed(error)) => {
                    let action = source.original_action().map(|label| {
                        let source = source.clone();
                        Button::new("open-preview-link")
                            .small()
                            .ghost()
                            .label(label)
                            .on_click(move |_, window, cx| source.open_original(window, cx))
                    });
                    body.child(error.clone()).children(action)
                }
                _ => body.child("Loading image…"),
            };
            return (toolbar.child(div().flex_1()), body.into_any_element());
        };

        let name = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .child(image.name.clone());
        let body = div()
            .flex_1()
            .min_h_0()
            .p_3()
            .bg(pal.code_bg)
            .child(view.clone());
        let toolbar = toolbar.child(name).children(image_actions(image, cx));
        (toolbar, body.into_any_element())
    }
}

pub(crate) fn contained_image(image: Arc<RenderImage>) -> impl IntoElement + Styled {
    // Fit the image after layout so its natural size cannot change the size of the tile.
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let fitted = ObjectFit::Contain.get_bounds(bounds, image.size(0));
            let _ = window.paint_image(bounds, fitted, Corners::default(), image, 0, false);
        },
    )
    .size_full()
}

pub(crate) fn image_actions(image: &Arc<LinkedImage>, cx: &Context<BunshnApp>) -> [Button; 2] {
    let copy = image.clone();
    let save = image.clone();
    [
        Button::new("copy-preview-image")
            .icon(icon("copy"))
            .small()
            .ghost()
            .tooltip("Copy image")
            .on_click(cx.listener(move |_, _, window, cx| copy_image(copy.clone(), window, cx))),
        Button::new("download-preview-image")
            .icon(icon("download"))
            .small()
            .ghost()
            .tooltip("Download image")
            .on_click(cx.listener(move |app, _, window, cx| {
                // Only the save dialog's starting folder.
                let dir = std::env::home_dir()
                    .map(|h| h.join("Downloads"))
                    .filter(|d| d.is_dir())
                    .unwrap_or_else(|| app.data_dir.clone());
                save_image(save.clone(), &dir, window, cx);
            })),
    ]
}

fn copy_image(image: Arc<LinkedImage>, window: &mut Window, cx: &mut App) {
    window
        .spawn(cx, async move |cx| {
            let result = cx
                .background_executor()
                .spawn(async move { clipboard_png(&image.rendered) })
                .await;
            let _ = cx.update(|window, cx| match result {
                Ok(image) => {
                    cx.write_to_clipboard(ClipboardItem::new_image(&image));
                    window.push_notification(Notification::success("Image copied"), cx);
                }
                Err(error) => window.push_notification(
                    Notification::error(format!("Could not copy image: {error}")),
                    cx,
                ),
            });
        })
        .detach();
}

fn save_image(image: Arc<LinkedImage>, dir: &Path, window: &mut Window, cx: &mut App) {
    let picked = cx.prompt_for_new_path(dir, Some(&image.name));
    window
        .spawn(cx, async move |cx| {
            let result = match picked.await {
                Ok(Ok(Some(path))) => smol::unblock(move || image.save(&path))
                    .await
                    .map_err(Into::into),
                Ok(Err(error)) => Err(error),
                _ => return,
            };
            let _ = cx.update(|window, cx| {
                let notice = match result {
                    Ok(()) => Notification::success("Image saved"),
                    Err(error) => Notification::error(format!("Could not save image: {error}")),
                };
                window.push_notification(notice, cx);
            });
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    // These tests only check logic. The full path picks Rust's `test` because GPUI's is also in scope.
    #[core::prelude::v1::test]
    fn recognizes_image_links_and_preserves_signed_queries() {
        let Source::Web(url) = Source::from_link(
            "https://example.com/screens/TEST.PNG?signature=abc#image",
            None,
        )
        .unwrap() else {
            panic!("expected web image");
        };
        assert_eq!(
            url.as_str(),
            "https://example.com/screens/TEST.PNG?signature=abc"
        );
        for url in [
            "https://github.com/user-attachments/assets/1234",
            "https://example.com/thumbnail?width=200&format=webp",
            "https://example.com/test%2Ejpeg",
        ] {
            assert!(matches!(Source::from_link(url, None), Some(Source::Web(_))));
        }
        for url in [
            "https://example.com/docs",
            "https://example.com/api?file=test.png",
            "https://user:password@example.com/image.png",
            "ftp://example.com/image.png",
        ] {
            assert!(Source::from_link(url, None).is_none());
        }
    }

    #[core::prelude::v1::test]
    fn links_name_files_of_the_workspace_only() {
        let root = std::env::temp_dir().join("bunshn-links");
        let abs = root.join("src/a b.rs").display().to_string();
        let file = |link: &str| workspace_file(link, Some(&root));
        let at = |line| Some(("src/a b.rs".to_owned(), line));
        assert_eq!(file("src/a%20b.rs"), at(0));
        assert_eq!(file("src/a%20b.rs:12"), at(11));
        assert_eq!(file("src/a%20b.rs:12:5"), at(11));
        assert_eq!(file("src/a%20b.rs#L12-L20"), at(11));
        assert_eq!(file(&format!("{abs}:3")), at(2));
        for outside in [
            "../a.rs",
            ".git/config",
            "C:/x/setup.cmd",
            r"\\host\share\a.cmd",
            "file://host/share/a.cmd",
            "mailto:a@example.com",
            "ms-settings:about",
            "#heading",
            "",
        ] {
            assert_eq!(file(outside), None, "{outside}");
        }
        assert_eq!(workspace_file("src/a.rs", None), None);
        let web = root.with_file_name("web");
        let web = web.to_string_lossy().replace('\\', "/");
        let folders = [web.clone()];
        let there = format!("{web}/a.css");
        let link = format!("{there}:3");
        assert_eq!(folder_file(&link, &folders), Some((there, 2)));
        assert_eq!(folder_file("a.css", &folders), None);
        assert_eq!(folder_file(&format!("{web}/../x"), &folders), None);
    }

    #[core::prelude::v1::test]
    fn links_of_a_file_start_from_its_folder() {
        for (link, folder, seen) in [
            ("b.md#top", "docs", "docs/b.md#top"),
            ("./img/a.png", "docs/x", "docs/x/img/a.png"),
            ("../../a%20b.rs#L3", "docs/x", "a%20b.rs#L3"),
            ("/README.md", "docs/x", "README.md"),
            ("README.md", "", "README.md"),
            ("#top", "docs", "#top"),
            (
                "https://example.com/../a",
                "docs",
                "https://example.com/../a",
            ),
            ("../../secret.md", "docs", "../secret.md"),
        ] {
            assert_eq!(from_root(link, folder), seen, "{link} in {folder}");
        }
        // Out of the project it stays, and nothing opens it.
        let root = std::env::temp_dir().join("bunshn-links");
        assert_eq!(workspace_file("../secret.md", Some(&root)), None);
    }

    #[core::prelude::v1::test]
    fn only_explicit_actions_can_start_or_retry_remote_images() {
        let remote = Source::from_link("https://example.com/photo.png", None).unwrap();
        let failed = State::Failed("Image was unavailable".into());
        assert!(!needs_load(&remote, None, false));
        assert!(!needs_load(&remote, Some(&failed), false));
        assert!(needs_load(&remote, None, true));
        assert!(needs_load(&remote, Some(&failed), true));

        let local = Source::from_link("photo.png", Some(Path::new("workspace"))).unwrap();
        assert!(needs_load(&local, None, false));
    }

    #[core::prelude::v1::test]
    fn refreshing_file_images_count_towards_the_load_limit() {
        let source = Source::from_link("photo.png", Some(Path::new("workspace"))).unwrap();
        let image = Arc::new(LinkedImage {
            name: "photo.png".into(),
            bytes: Vec::new(),
            rendered: Arc::new(RenderImage::new([Frame::new(image::RgbaImage::new(1, 1))])),
        });
        let loaded_at = Instant::now() - FILE_FRESHNESS;
        let mut cache = Cache::default();
        cache.entries.push_back((
            source.clone(),
            State::Ready {
                image,
                loaded_at,
                refresh: None,
            },
        ));
        assert!(needs_load(&source, cache.state(&source), false));
        assert_eq!(cache.loading(), 0);

        let Some((_, State::Ready { refresh, .. })) = cache.entries.front_mut() else {
            panic!("expected a ready image");
        };
        *refresh = Some(Task::ready(()));
        assert!(!needs_load(&source, cache.state(&source), false));
        assert!(!needs_load(&source, cache.state(&source), true));
        assert_eq!(cache.loading(), 1);
    }

    #[core::prelude::v1::test]
    fn accepts_workspace_links_with_spaces_and_rejects_other_schemes() {
        let root = Path::new("project");
        assert!(matches!(
            Source::from_link("images/a%20b.png", Some(root)),
            Some(Source::File { path, .. }) if path == Path::new("images/a b.png")
        ));
        assert!(Source::from_link("images/a.png", None).is_none());
        assert!(Source::from_link("sandbox:/other/image.png", Some(root)).is_none());
        assert!(read_workspace_image(root, Path::new("../other.png"), false).is_err());
        assert!(read_workspace_image(root, Path::new(".git/other.png"), true).is_err());
    }

    #[core::prelude::v1::test]
    fn denied_file_links_have_no_original_action() {
        let root = Path::new("workspace");
        for link in ["../image.png", ".git/image.png"] {
            let source = Source::from_link(link, Some(root)).unwrap();
            assert_eq!(source.original_action(), None);
        }
        let local = Source::from_link("images/test.png", Some(root)).unwrap();
        assert_eq!(local.original_action(), Some("Show in folder"));
        let web = Source::from_link("https://example.com/image.png", None).unwrap();
        assert_eq!(web.original_action(), Some("Open original link"));
    }

    #[cfg(windows)]
    #[core::prelude::v1::test]
    fn explorer_paths_omit_only_the_verbatim_drive_prefix() {
        let ordinary = PathBuf::from(r"C:\with spaces\é.png");
        let verbatim = PathBuf::from(r"\\?\C:\with spaces\é.png");
        let unc = PathBuf::from(r"\\?\UNC\host\share\image.png");
        assert_eq!(
            explorer_image_path(verbatim).as_os_str(),
            ordinary.as_os_str()
        );
        assert_eq!(explorer_image_path(ordinary.clone()), ordinary);
        assert_eq!(explorer_image_path(unc.clone()), unc);
    }

    #[core::prelude::v1::test]
    fn saves_original_bytes_and_preserves_colors_when_copied() {
        fn png(width: u32) -> Vec<u8> {
            let mut bytes = Vec::new();
            let pixels = [11, 22, 198, 255].repeat(width as usize);
            image::codecs::png::PngEncoder::new(&mut bytes)
                .write_image(&pixels, width, 1, image::ExtendedColorType::Rgba8)
                .unwrap();
            bytes
        }

        let source = Source::from_link("https://example.com/photo.png", None).unwrap();
        let bytes = png(1);
        let loaded = decode(&source, bytes.clone()).unwrap();
        assert_eq!(loaded.name, "photo.png");
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("bunshn-image-test-{timestamp}.png"));
        loaded.save(&path).unwrap();
        let saved = std::fs::read(&path);
        #[cfg(windows)]
        let linked = {
            let link = format!("/{}", path.to_string_lossy().replace('\\', "/"));
            let source = Source::from_link(&link, Some(Path::new("workspace"))).unwrap();
            assert!(source.requires_click());
            assert!(!needs_load(&source, None, false));
            assert!(needs_load(&source, None, true));
            let Source::File { root, path } = source else {
                panic!("expected a Windows file link");
            };
            assert!(read_workspace_image(&root, &path, false).is_err());
            read_workspace_image(&root, &path, true)
        };
        std::fs::remove_file(path).unwrap();
        assert_eq!(saved.unwrap(), bytes);
        #[cfg(windows)]
        assert_eq!(linked.unwrap(), bytes);
        let copied = clipboard_png(&loaded.rendered).unwrap();
        let copied = image::load_from_memory(&copied.bytes).unwrap().to_rgba8();
        assert_eq!(copied.as_raw(), &[11, 22, 198, 255]);
        assert!(decode(&source, b"<!doctype html>".to_vec()).is_err());
        assert!(decode(&source, png(8193)).is_err());
    }
}
