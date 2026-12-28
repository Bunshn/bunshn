//! Mermaid fences in chat messages, drawn as images.
//!
//! A finished message is split into markdown and diagram segments. Each diagram renders to SVG on
//! the background executor (`mermaid-rs-renderer`; pure Rust, no browser) and is
//! shown through GPUI's SVG image path. Results are cached by source and theme.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui_kit::component::{
    ActiveTheme as _, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    clipboard::Clipboard,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::BunshnApp;
use crate::linked_image::free;
use crate::sidebar::icon;
use crate::theme::{self, Palette};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Mermaid,
    Svg,
    /// Drawn by a hidden webview (`html.rs`).
    Html,
}

impl Kind {
    pub(crate) fn from_info(info: &str) -> Option<Kind> {
        let lang = info.split_whitespace().next()?.to_ascii_lowercase();
        match lang.as_str() {
            "mermaid" | "mmd" => Some(Kind::Mermaid),
            "svg" => Some(Kind::Svg),
            "html" | "htm" => Some(Kind::Html),
            _ => None,
        }
    }

    /// HTML that only holds an SVG is drawn natively.
    pub(crate) fn for_source(self, src: &str) -> Kind {
        match self {
            Kind::Html if is_svg(src) => Kind::Svg,
            kind => kind,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Kind::Mermaid => "Mermaid",
            Kind::Svg => "SVG",
            Kind::Html => "HTML",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Segment<'a> {
    Text(&'a str),
    Diagram {
        kind: Kind,
        lang: &'a str,
        src: &'a str,
    },
}

/// An open fence: its char, length and indent.
fn fence(line: &str) -> Option<(char, usize, &str)> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None;
    }
    let ch = trimmed.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let n = trimmed.chars().take_while(|c| *c == ch).count();
    (n >= 3).then(|| (ch, n, trimmed[n..].trim()))
}

/// Whether a fence's source is a lone SVG document (an optional XML prolog, then `<svg`).
fn is_svg(src: &str) -> bool {
    let mut s = src.trim_start();
    while let Some(rest) = s.strip_prefix("<?").or_else(|| s.strip_prefix("<!")) {
        match rest.find('>') {
            Some(i) => s = rest[i + 1..].trim_start(),
            None => return false,
        }
    }
    s.starts_with("<svg") && src.trim_end().ends_with("</svg>")
}

/// An open fence while splitting: char, length, the diagram kind and lang with the source's
/// start offset (None for other fences), and the fence's start offset.
type OpenFence<'a> = (char, usize, Option<(Kind, &'a str, usize)>, usize);

/// Whether a fence with this word is drawn as a diagram.
pub fn is_diagram(info: &str) -> bool {
    Kind::from_info(info).is_some()
}

/// Splits markdown into text and closed diagram fences. Other fences are left in the text, so a
/// diagram fence shown inside them stays code. An unclosed diagram fence stays text.
pub fn split(text: &str) -> Vec<Segment<'_>> {
    let mut out = Vec::new();
    let mut text_start = 0;
    let mut open: Option<OpenFence> = None;
    let mut pos = 0;
    for line in text.split_inclusive('\n') {
        let start = pos;
        pos += line.len();
        let body = line.trim_end_matches(['\n', '\r']);
        match open {
            None => {
                if let Some((ch, n, info)) = fence(body) {
                    if ch == '`' && info.contains('`') {
                        continue;
                    }
                    let diagram = Kind::from_info(info)
                        .map(|k| (k, info.split_whitespace().next().unwrap_or(""), pos));
                    open = Some((ch, n, diagram, start));
                }
            }
            Some((ch, n, diagram, fence_start)) => {
                let closes =
                    fence(body).is_some_and(|(c, m, rest)| c == ch && m >= n && rest.is_empty());
                if !closes {
                    continue;
                }
                open = None;
                if let Some((kind, lang, src_start)) = diagram {
                    let src = &text[src_start..start];
                    let kind = kind.for_source(src);
                    if fence_start > text_start {
                        out.push(Segment::Text(&text[text_start..fence_start]));
                    }
                    out.push(Segment::Diagram { kind, lang, src });
                    text_start = pos;
                }
            }
        }
    }
    if text_start < text.len() {
        out.push(Segment::Text(&text[text_start..]));
    }
    out
}

/// A rendered diagram (an SVG rasterised by GPUI at `SCALE`) or why it failed.
#[derive(Clone)]
pub enum State {
    Pending,
    Ready {
        image: Arc<RenderImage>,
        w: f32,
        h: f32,
    },
    Failed(String),
}

/// Rendered diagrams by [`key`], for the shown thread and palette only: each bitmap is up to
/// `MAX_BITMAP`, so entries nothing will draw again are dropped (also from the GPU).
#[derive(Default)]
pub struct Cache {
    map: std::cell::RefCell<HashMap<u64, State>>,
    /// The entries shown since the last `sweep`.
    used: std::cell::RefCell<HashSet<u64>>,
    /// Hash of the colours the entries were drawn with.
    colours: std::cell::Cell<u64>,
}

impl Cache {
    /// Drop every diagram, e.g. on leaving a thread.
    pub fn clear(&self, cx: &mut App) {
        for (_, s) in self.map.borrow_mut().drain() {
            if let State::Ready { image, .. } = s {
                free(image, cx);
            }
        }
    }

    /// Drop the diagrams that were not shown since the last call. A page someone types on leaves
    /// one behind at every pause.
    pub fn sweep(&self, cx: &mut App) {
        let used = self.used.take();
        let mut map = self.map.borrow_mut();
        for (_, s) in map.extract_if(|k, _| !used.contains(k)) {
            if let State::Ready { image, .. } = s {
                free(image, cx);
            }
        }
    }

    /// Store a finished render, unless a clear dropped its entry while it ran (then nothing
    /// draws it).
    fn finish(&self, k: u64, state: State) {
        if let Some(slot @ State::Pending) = self.map.borrow_mut().get_mut(&k) {
            *slot = state;
        }
    }

    fn has(&self, image: &Arc<RenderImage>) -> bool {
        let same = |s: &State| matches!(s, State::Ready { image: i, .. } if Arc::ptr_eq(i, image));
        self.map.borrow().values().any(same)
    }

    /// Drop every diagram when the palette changed: no key with the old colours comes back.
    fn retheme(&self, colours: &Colours, cx: &mut App) {
        use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
        let tag = BuildHasherDefault::<DefaultHasher>::default().hash_one(colours);
        if self.colours.replace(tag) != tag {
            self.clear(cx);
        }
    }
}

fn key(kind: Kind, src: &str, colours: &Colours) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    (kind, src, colours).hash(&mut h);
    h.finish()
}

pub(crate) fn hex(c: Hsla) -> String {
    let c = Rgba::from(c);
    let b = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
    format!("#{:02x}{:02x}{:02x}", b(c.r), b(c.g), b(c.b))
}

/// The app palette as SVG colours, so diagrams look like the rest of the chat.
#[derive(Clone, Hash, PartialEq, Eq)]
struct Colours {
    dark: bool,
    /// Card background behind the diagram.
    bg: String,
    fg: String,
    muted_fg: String,
    /// Node fill.
    node: String,
    border: String,
    /// Notes, activations, clusters.
    soft: String,
    primary: String,
    /// Series colours (pie slices, git branches).
    series: [String; 6],
    /// Font family (Settings > Appearance > Diagram font).
    font: String,
}

impl Colours {
    fn of(pal: &Palette, dark: bool) -> Self {
        Colours {
            dark,
            font: theme::diagram_font().to_string(),
            bg: hex(pal.code_bg),
            fg: hex(pal.foreground),
            muted_fg: hex(pal.muted_fg),
            // Light palettes put the message surface too close to the code background.
            node: hex(if dark {
                pal.message_surface
            } else {
                pal.background
            }),
            border: hex(pal.border),
            soft: hex(pal.muted),
            primary: hex(pal.primary),
            series: [
                pal.primary,
                pal.success,
                pal.warning,
                pal.info,
                pal.error,
                pal.accent,
            ]
            .map(hex),
        }
    }

    fn mermaid(&self) -> mermaid_rs_renderer::Theme {
        let mut t = if self.dark {
            mermaid_rs_renderer::Theme::dark()
        } else {
            mermaid_rs_renderer::Theme::modern()
        };
        let s = |v: &String| v.clone();
        t.font_family = format!("{}, sans-serif", self.font);
        t.font_size = theme::text::LG;
        t.background = s(&self.bg);
        t.primary_color = s(&self.node);
        t.primary_text_color = s(&self.fg);
        t.primary_border_color = s(&self.border);
        t.line_color = s(&self.muted_fg);
        t.secondary_color = s(&self.soft);
        t.tertiary_color = s(&self.node);
        t.edge_label_background = s(&self.bg);
        t.cluster_background = s(&self.bg);
        t.cluster_border = s(&self.border);
        t.text_color = s(&self.fg);
        t.sequence_actor_fill = s(&self.node);
        t.sequence_actor_border = s(&self.border);
        t.sequence_actor_line = s(&self.muted_fg);
        t.sequence_note_fill = s(&self.soft);
        t.sequence_note_border = s(&self.border);
        t.sequence_activation_fill = s(&self.soft);
        t.sequence_activation_border = s(&self.muted_fg);
        t.git_colors = std::array::from_fn(|i| s(&self.series[i % 6]));
        t.git_inv_colors = std::array::from_fn(|_| s(&self.fg));
        t.git_branch_label_colors = std::array::from_fn(|_| s(&self.bg));
        t.git_commit_label_color = s(&self.fg);
        t.git_commit_label_background = s(&self.node);
        t.git_tag_label_color = s(&self.fg);
        t.git_tag_label_background = s(&self.soft);
        t.git_tag_label_border = s(&self.border);
        t.pie_colors = std::array::from_fn(|i| s(&self.series[i % 6]));
        t.pie_title_text_color = s(&self.fg);
        t.pie_section_text_color = s(&self.bg);
        t.pie_legend_text_color = s(&self.fg);
        t.pie_stroke_color = s(&self.bg);
        t.pie_outer_stroke_color = s(&self.border);
        t.pie_opacity = 0.9;
        t.pie_title_text_size = theme::text::XL;
        t.pie_section_text_size = theme::text::LG;
        t.pie_legend_text_size = theme::text::LG;
        t
    }
}

/// Renders the source to SVG in the app's colours.
fn to_svg(kind: Kind, src: &str, colours: &Colours) -> Result<String, String> {
    match kind {
        Kind::Mermaid => {
            let opts = mermaid_rs_renderer::RenderOptions {
                theme: colours.mermaid(),
                ..Default::default()
            };
            mermaid_rs_renderer::render_with_options(src, opts).map_err(|e| e.to_string())
        }
        Kind::Svg => Ok(src.to_owned()),
        Kind::Html => Err("HTML is drawn by the webview".into()),
    }
}

/// The root `viewBox` size.
fn view_box(svg: &str) -> Option<(f32, f32)> {
    let root = &svg[svg.find("<svg")?..];
    let root = &root[..root.find('>')?];
    let vb = &root[root.find("viewBox=\"")? + 9..];
    let vb = &vb[..vb.find('"')?];
    let n: Vec<f32> = vb
        .split([' ', ','])
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse().ok())
        .collect();
    match n[..] {
        [_, _, w, h] if w > 0. && h > 0. => Some((w, h)),
        _ => None,
    }
}

/// Biggest bitmap a diagram may take (bytes, RGBA) before it is rasterised at 1x.
const MAX_BITMAP: f32 = 16. * 1024. * 1024.;

thread_local! {
    /// Set while `svg` runs a renderer that is expected to panic on bad input.
    static CATCHING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether a panic on this thread is caught on purpose (the panic hook skips logging it).
pub fn catching_panic() -> bool {
    CATCHING.with(|c| c.get())
}

/// Where in `svg` the links are that lead outside it.
fn outside_links(svg: &str) -> Result<Vec<std::ops::Range<usize>>, String> {
    // As the renderer reads it.
    let opt = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let doc = roxmltree::Document::parse_with_options(svg, opt).map_err(|e| e.to_string())?;
    let inside = |v: &str| {
        v.is_empty()
            || (v.starts_with("data:") && v.contains(','))
            || (v.starts_with('#') && !v.contains(['/', '\\']))
    };
    let mut out: Vec<_> = doc
        .descendants()
        .flat_map(|n| n.attributes())
        .filter(|a| a.name() == "href" && !inside(a.value()))
        .map(|a| a.range_value())
        .collect();
    out.sort_by_key(|r| r.start);
    out.dedup();
    Ok(out)
}

/// `svg` without links to anything outside it. The renderer opens every picture an SVG names,
/// and a name like `\\host\share\a.png` makes Windows offer that host the user's login.
fn closed(mut svg: String) -> Result<String, String> {
    for link in outside_links(&svg)?.into_iter().rev() {
        svg.replace_range(link, "");
    }
    // One put together from XML entities can survive that.
    if outside_links(&svg)?.is_empty() {
        Ok(svg)
    } else {
        Err("it links to files outside it".into())
    }
}

/// The diagram as SVG.
fn svg(kind: Kind, src: &str, colours: &Colours) -> Result<String, String> {
    caught(|| to_svg(kind, src, colours).and_then(closed))
        .unwrap_or_else(|| Err("the renderer crashed on this diagram".into()))
}

/// Runs a renderer that may panic on bad input. `None`: it did.
pub(crate) fn caught<T>(f: impl FnOnce() -> T + std::panic::UnwindSafe) -> Option<T> {
    CATCHING.with(|c| c.set(true));
    let r = std::panic::catch_unwind(f);
    CATCHING.with(|c| c.set(false));
    r.ok()
}

/// Renders and rasterises a diagram, at 2x so it stays sharp on high-DPI screens unless that
/// would be very large.
fn render(kind: Kind, src: &str, colours: &Colours, svgs: &SvgRenderer) -> State {
    let svg = match svg(kind, src, colours) {
        Ok(s) => s,
        Err(e) => return State::Failed(e),
    };
    // GPUI rasterises at `SMOOTH_SVG_SCALE_FACTOR` (2) times the scale it is given. An SVG without
    // a `viewBox` gets the full scale; GPUI caps the bitmap at 8192 px a side.
    let big = view_box(&svg).is_some_and(|(w, h)| w * h * 16. > MAX_BITMAP);
    let scale = if big { 0.5 } else { 1. };
    match svgs.render_single_frame(svg.as_bytes(), scale) {
        Ok(image) => {
            let size = image.size(0);
            let px_per = scale * SMOOTH_SVG_SCALE_FACTOR;
            State::Ready {
                image,
                w: size.width.0 as f32 / px_per,
                h: size.height.0 as f32 / px_per,
            }
        }
        Err(e) => State::Failed(e.to_string()),
    }
}

impl BunshnApp {
    /// Markdown with Mermaid fences drawn as diagrams.
    pub(crate) fn rich_text(
        &self,
        id: String,
        text: &str,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let segments = split(text);
        if !segments
            .iter()
            .any(|s| matches!(s, Segment::Diagram { .. }))
        {
            return self.chat_markdown(&id, text, pal, cx).into_any_element();
        }
        let mut col = div().flex().flex_col().gap(px(10.));
        for (i, seg) in segments.into_iter().enumerate() {
            col = col.child(match seg {
                Segment::Text(t) => self
                    .chat_markdown(&format!("{id}-{i}"), t, pal, cx)
                    .into_any_element(),
                Segment::Diagram { kind, lang, src } => {
                    let id = format!("{id}-{i}");
                    self.render_diagram(id, kind, lang, src, self.chat_w - 24., pal, cx)
                }
            });
        }
        col.into_any_element()
    }

    /// Snapshots an HTML fence in the webview (`html.rs`), then decodes it off the main thread.
    fn request_html(
        &self,
        k: u64,
        src: &str,
        width: f32,
        colours: &Colours,
        cx: &mut Context<Self>,
    ) {
        let base = crate::html::Base {
            dark: colours.dark,
            fg: colours.fg.clone(),
            bg: colours.bg.clone(),
            link: colours.primary.clone(),
            border: colours.border.clone(),
        };
        let (tx, rx) = async_channel::bounded(1);
        self.html.request(
            crate::html::document(src, &base, false),
            width,
            tx,
            &self.data_dir,
        );
        let svgs = cx.svg_renderer();
        cx.spawn(async move |this, cx| {
            let state = match rx.recv().await {
                Ok(Ok(snap)) => {
                    cx.background_executor()
                        .spawn(async move {
                            let image = Image::from_bytes(ImageFormat::Png, snap.png);
                            match image.to_image_data(svgs) {
                                Ok(image) => State::Ready {
                                    image,
                                    w: snap.w,
                                    h: snap.h,
                                },
                                Err(e) => State::Failed(e.to_string()),
                            }
                        })
                        .await
                }
                Ok(Err(e)) => State::Failed(e),
                Err(_) => State::Failed("the webview closed".into()),
            };
            let _ = this.update(cx, |app, cx| {
                app.diagrams.finish(k, state);
                cx.notify();
            });
        })
        .detach();
    }

    /// A diagram in a card `width` px wide.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_diagram(
        &self,
        id: String,
        kind: Kind,
        lang: &str,
        src: &str,
        width: f32,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colours = Colours::of(pal, cx.theme().is_dark());
        self.diagrams.retheme(&colours, cx);
        // Room left for the image inside the card.
        let avail = (width - 24.).max(120.);
        // HTML is laid out at the card's width, in 50px steps so resizing rarely redraws.
        let html_w = ((avail / 50.).floor() * 50.).clamp(200., 1550.);
        let k = match kind {
            Kind::Html => key(kind, &format!("{src}\0{html_w}"), &colours),
            _ => key(kind, src, &colours),
        };
        self.diagrams.used.borrow_mut().insert(k);
        let state = self.diagrams.map.borrow().get(&k).cloned();
        let state = match state {
            Some(s) => s,
            None if kind == Kind::Html => {
                self.diagrams.map.borrow_mut().insert(k, State::Pending);
                self.request_html(k, src, html_w, &colours, cx);
                State::Pending
            }
            None => {
                self.diagrams.map.borrow_mut().insert(k, State::Pending);
                let src = src.to_owned();
                let colours = colours.clone();
                let svgs = cx.svg_renderer();
                cx.spawn(async move |this, cx| {
                    let state = cx
                        .background_executor()
                        .spawn(async move { render(kind, &src, &colours, &svgs) })
                        .await;
                    let _ = this.update(cx, |app, cx| {
                        app.diagrams.finish(k, state);
                        cx.notify();
                    });
                })
                .detach();
                State::Pending
            }
        };
        let ready = match &state {
            State::Ready { image, w, h } => Some((image.clone(), *w, *h)),
            _ => None,
        };
        #[cfg(target_os = "linux")]
        let browser = (kind == Kind::Html).then(|| {
            let src = src.to_owned();
            Button::new(ElementId::Name(format!("browser-{id}").into()))
                .ghost()
                .xsmall()
                .icon(icon("external-link"))
                .label("Open in browser")
                .tooltip("Runs its scripts. It may contact hosts it names.")
                .on_click(cx.listener(move |app, _, window, cx| {
                    app.open_in_browser(src.clone(), window, cx);
                }))
        });
        #[cfg(not(target_os = "linux"))]
        let browser: Option<Button> = None;
        let header = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(12.))
            .py(px(6.))
            .text_size(px(theme::text::XS))
            .text_color(pal.muted_fg)
            .child(div().flex_1().child(kind.label()))
            .when_some(ready.clone(), |d, (image, w, h)| {
                let src = src.to_owned();
                d.child(
                    Button::new(ElementId::Name(format!("max-{id}").into()))
                        .icon(icon("maximize-2"))
                        .ghost()
                        .xsmall()
                        .tooltip("Maximise")
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.open_viewer(kind, src.clone(), image.clone(), w, h, window, cx);
                        })),
                )
            })
            .when(kind == Kind::Html && cfg!(windows), |d| {
                let src = src.to_owned();
                d.child(
                    Button::new(ElementId::Name(format!("live-{id}").into()))
                        .ghost()
                        .xsmall()
                        .label("Interactive")
                        .tooltip("Open in the Preview tab, with scripts on")
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.open_preview(src.clone(), window, cx);
                        })),
                )
            })
            .children(browser)
            .child(
                Clipboard::new(ElementId::Name(format!("copy-{id}").into()))
                    .value(src.to_owned())
                    .tooltip("Copy source"),
            );
        let body = match state {
            State::Pending => div()
                .px(px(12.))
                .pb(px(10.))
                .text_size(px(theme::text::SM))
                .text_color(pal.muted_fg)
                .child("Rendering…")
                .into_any_element(),
            State::Ready { image, w, h } => {
                let fit = (avail / w).min(1.);
                let src = src.to_owned();
                let full = image.clone();
                div()
                    .flex()
                    .justify_center()
                    .px(px(12.))
                    .pb(px(12.))
                    .child(
                        // Click to maximise.
                        div()
                            .id(ElementId::Name(format!("img-{id}").into()))
                            .cursor_pointer()
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.open_viewer(kind, src.clone(), full.clone(), w, h, window, cx);
                            }))
                            .child(
                                img(ImageSource::Render(image))
                                    .w(px(w * fit))
                                    .h(px(h * fit)),
                            ),
                    )
                    .into_any_element()
            }
            State::Failed(err) => div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .px(px(12.))
                .pb(px(10.))
                .child(
                    div()
                        .text_size(px(theme::text::SM))
                        .text_color(pal.muted_fg)
                        .child(format!("Could not draw this diagram: {err}")),
                )
                .child(crate::timeline::markdown(
                    ElementId::Name(format!("{id}-src").into()),
                    // A file can be a megabyte, and every line here is laid out.
                    &format!(
                        "```{lang}\n{}\n```",
                        src[..src.floor_char_boundary(8000)].trim_end()
                    ),
                    pal,
                ))
                .into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .rounded(px(8.))
            .border_1()
            .border_color(pal.border)
            .bg(pal.code_bg)
            .overflow_hidden()
            .child(header)
            .child(body)
            .into_any_element()
    }
}

/// A diagram shown over a whole window, to zoom and pan (the card's Maximise).
pub struct Viewer {
    /// The one it is over.
    window: AnyWindowHandle,
    kind: Kind,
    src: String,
    image: Arc<RenderImage>,
    w: f32,
    h: f32,
    /// A sharper rendering of an SVG for zooming in; dropped from the GPU when the viewer closes.
    hi: Option<Arc<RenderImage>>,
    /// `None` fits the window.
    zoom: Option<f32>,
    scroll: ScrollHandle,
    /// Pan in progress: where the drag started and the scroll offset then.
    drag: Option<(Point<Pixels>, Point<Pixels>)>,
}

/// Zoom steps of the viewer's buttons and Ctrl+wheel.
const ZOOM_STEP: f32 = 1.25;
const ZOOM_MIN: f32 = 0.1;
const ZOOM_MAX: f32 = 8.;
/// Biggest bitmap of the viewer's sharp rendering (bytes, RGBA).
const MAX_HI_BITMAP: f32 = 48. * 1024. * 1024.;

/// The scale to rasterise an SVG of `vb` at for the viewer, if sharper than the card's (1).
fn hi_scale(vb: (f32, f32)) -> Option<f32> {
    let s = (MAX_HI_BITMAP / (vb.0 * vb.1 * 4. * SMOOTH_SVG_SCALE_FACTOR.powi(2)))
        .sqrt()
        .min(4.);
    (s >= 1.5).then_some(s)
}

impl BunshnApp {
    #[expect(clippy::too_many_arguments)]
    pub(crate) fn open_viewer(
        &mut self,
        kind: Kind,
        src: String,
        image: Arc<RenderImage>,
        w: f32,
        h: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.viewer = Some(Viewer {
            window: window.window_handle(),
            kind,
            src: src.clone(),
            image,
            w,
            h,
            hi: None,
            zoom: None,
            scroll: ScrollHandle::new(),
            drag: None,
        });
        cx.notify();
        if kind == Kind::Html {
            return;
        }
        let colours = Colours::of(&theme::palette(cx), cx.theme().is_dark());
        let svgs = cx.svg_renderer();
        cx.spawn(async move |this, cx| {
            let want = src.clone();
            let hi = cx
                .background_executor()
                .spawn(async move {
                    let svg = svg(kind, &src, &colours).ok()?;
                    let scale = hi_scale(view_box(&svg)?)?;
                    svgs.render_single_frame(svg.as_bytes(), scale).ok()
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if let (Some(v), Some(hi)) = (&mut app.viewer, hi)
                    && v.src == want
                {
                    v.hi = Some(hi);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn close_viewer(&mut self, cx: &mut Context<Self>) {
        if let Some(v) = self.viewer.take() {
            // The card's picture is the cache's, unless that was cleared under the viewer.
            let own = (!self.diagrams.has(&v.image)).then_some(v.image);
            for image in v.hi.into_iter().chain(own) {
                free(image, cx);
            }
        }
        cx.notify();
    }

    /// Close it if it is over this window. Whether it was.
    pub(crate) fn close_viewer_in(&mut self, at: AnyWindowHandle, cx: &mut Context<Self>) -> bool {
        let its = self.viewer.as_ref().is_some_and(|v| v.window == at);
        if its {
            self.close_viewer(cx);
        }
        its
    }

    /// The zoom that fits the diagram in the viewer's body.
    fn viewer_fit(&self, window: &Window) -> f32 {
        let Some(v) = &self.viewer else { return 1. };
        let size = window.viewport_size();
        // Window margins, toolbar and body padding.
        let aw = (size.width.as_f32() - 48. - 32.).max(100.);
        let ah = (size.height.as_f32() - 48. - 44. - 32.).max(100.);
        (aw / v.w).min(ah / v.h).clamp(ZOOM_MIN, ZOOM_MAX)
    }

    fn viewer_zoom(&mut self, factor: Option<f32>, window: &mut Window, cx: &mut Context<Self>) {
        let fit = self.viewer_fit(window);
        if let Some(v) = &mut self.viewer {
            v.zoom = factor.map(|f| (v.zoom.unwrap_or(fit) * f).clamp(ZOOM_MIN, ZOOM_MAX));
            cx.notify();
        }
    }

    pub(crate) fn render_viewer(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let here = window.window_handle();
        let v = self.viewer.as_ref().filter(|v| v.window == here)?;
        let pal = theme::palette(cx);
        let zoom = v.zoom.unwrap_or_else(|| self.viewer_fit(window));
        let image = v.hi.clone().unwrap_or_else(|| v.image.clone());
        let tool = |id: &'static str, glyph: &'static str, tip: &'static str| {
            Button::new(id)
                .icon(icon(glyph))
                .ghost()
                .small()
                .tooltip(tip)
        };
        let toolbar = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .h(px(44.))
            .px(px(12.))
            .border_b_1()
            .border_color(pal.border)
            .text_size(px(theme::text::SM))
            .text_color(pal.muted_fg)
            .child(div().flex_1().child(v.kind.label()))
            .child(
                tool("viewer-out", "zoom-out", "Zoom out (Ctrl+wheel)").on_click(cx.listener(
                    |app, _, window, cx| app.viewer_zoom(Some(1. / ZOOM_STEP), window, cx),
                )),
            )
            .child(
                Button::new("viewer-fit")
                    .label(format!("{:.0}%", zoom * 100.))
                    .ghost()
                    .small()
                    .selected(v.zoom.is_none())
                    .tooltip("Fit to window")
                    .on_click(cx.listener(|app, _, window, cx| app.viewer_zoom(None, window, cx))),
            )
            .child(
                tool("viewer-in", "zoom-in", "Zoom in (Ctrl+wheel)").on_click(
                    cx.listener(|app, _, window, cx| app.viewer_zoom(Some(ZOOM_STEP), window, cx)),
                ),
            )
            .child(
                Button::new("viewer-1x")
                    .label("1:1")
                    .ghost()
                    .small()
                    .tooltip("Actual size")
                    .on_click(cx.listener(|app, _, _, cx| {
                        if let Some(v) = &mut app.viewer {
                            v.zoom = Some(1.);
                            cx.notify();
                        }
                    })),
            )
            .child(
                Clipboard::new("viewer-copy")
                    .value(v.src.clone())
                    .tooltip("Copy source"),
            )
            .child(
                tool("viewer-close", "x", "Close (Esc)")
                    .on_click(cx.listener(|app, _, _, cx| app.close_viewer(cx))),
            );
        let body = div()
            .id("viewer-body")
            .flex_1()
            .min_h_0()
            .overflow_scroll()
            .track_scroll(&v.scroll)
            .bg(pal.code_bg)
            .when(v.drag.is_some(), |d| d.cursor_grabbing())
            .when(v.drag.is_none(), |d| d.cursor_grab())
            .on_scroll(cx.listener(|app, ev: &ScrollEvent, window, cx| {
                if !ev.modifiers.control {
                    return;
                }
                let dy = ev.delta.pixel_delta(px(20.)).y.as_f32();
                if dy != 0. {
                    let f = if dy > 0. { ZOOM_STEP } else { 1. / ZOOM_STEP };
                    app.viewer_zoom(Some(f), window, cx);
                }
                cx.stop_propagation();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|app, ev: &MouseDownEvent, _, cx| {
                    if let Some(v) = &mut app.viewer {
                        v.drag = Some((ev.position, v.scroll.offset()));
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|app, ev: &MouseMoveEvent, _, cx| {
                let Some(v) = &mut app.viewer else { return };
                let Some((start, off)) = v.drag else { return };
                if !ev.dragging() {
                    v.drag = None;
                    cx.notify();
                    return;
                }
                let max = v.scroll.max_offset();
                let to = off + (ev.position - start);
                v.scroll.set_offset(point(
                    to.x.clamp(-max.x, px(0.)),
                    to.y.clamp(-max.y, px(0.)),
                ));
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|app, _: &MouseUpEvent, _, cx| {
                    if let Some(v) = &mut app.viewer {
                        v.drag = None;
                        cx.notify();
                    }
                }),
            )
            .child(
                // At least the body's size, so a small diagram sits in the middle.
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .min_w_full()
                    .min_h_full()
                    .p(px(16.))
                    .child(
                        img(ImageSource::Render(image))
                            .flex_none()
                            .w(px(v.w * zoom))
                            .h(px(v.h * zoom)),
                    ),
            );
        Some(
            div()
                .id("viewer-scrim")
                .absolute()
                .inset_0()
                .occlude()
                .p(px(24.))
                .bg(hsla(
                    0.,
                    0.,
                    0.,
                    if cx.theme().is_dark() { 0.6 } else { 0.35 },
                ))
                .on_click(cx.listener(|app, _, _, cx| app.close_viewer(cx)))
                .child(
                    div()
                        .id("viewer-card")
                        .size_full()
                        .flex()
                        .flex_col()
                        .rounded(px(10.))
                        .border_1()
                        .border_color(pal.border)
                        .bg(pal.background)
                        .overflow_hidden()
                        // Clicks inside stay inside (the scrim closes).
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(toolbar)
                        .child(body),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Colours, Kind, Segment, hi_scale, is_svg, split, svg, view_box};

    #[test]
    fn catching_flag_cleared_after_render() {
        // The panic hook must log panics again once a diagram render is over.
        assert!(!super::catching_panic());
        let _ = svg(Kind::Mermaid, "graph TD\n  A -->", &test_colours());
        assert!(!super::catching_panic());
    }

    #[test]
    fn viewer_hi_scale() {
        // Small diagrams get up to 4x; huge ones are already as sharp as the cap allows.
        assert_eq!(hi_scale((400., 300.)), Some(4.));
        assert!(hi_scale((800., 600.)).is_some_and(|s| s > 1.5 && s < 4.));
        assert_eq!(hi_scale((6000., 6000.)), None);
    }

    fn test_colours() -> Colours {
        let c = |s: &str| s.to_owned();
        Colours {
            dark: true,
            font: c("Inter"),
            bg: c("#181825"),
            fg: c("#cdd6f4"),
            muted_fg: c("#a6adc8"),
            node: c("#313244"),
            border: c("#585b70"),
            soft: c("#45475a"),
            primary: c("#89b4fa"),
            series: [
                "#89b4fa", "#a6e3a1", "#f9e2af", "#89dceb", "#f38ba8", "#cba6f7",
            ]
            .map(c),
        }
    }

    #[test]
    fn splits_diagram_fences() {
        let t = "Intro\n\n```mermaid\nflowchart LR\n  A-->B\n```\n\nAfter\n```rust\nlet x = 1;\n```\n~~~puml\nA -> B\n~~~\n";
        assert_eq!(
            split(t),
            vec![
                Segment::Text("Intro\n\n"),
                Segment::Diagram {
                    kind: Kind::Mermaid,
                    lang: "mermaid",
                    src: "flowchart LR\n  A-->B\n",
                },
                // PlantUML is not drawn (licences: see Cargo.toml), so it stays code.
                Segment::Text("\nAfter\n```rust\nlet x = 1;\n```\n~~~puml\nA -> B\n~~~\n"),
            ]
        );
    }

    #[test]
    fn leaves_nested_and_unclosed_fences() {
        let nested = "````markdown\n```mermaid\nA-->B\n```\n````\n";
        assert_eq!(split(nested), vec![Segment::Text(nested)]);
        let open = "```mermaid\nA-->B\n";
        assert_eq!(split(open), vec![Segment::Text(open)]);
    }

    #[test]
    fn renders_mermaid() {
        let svg = svg(
            Kind::Mermaid,
            "sequenceDiagram\n  A->>B: hi\n",
            &test_colours(),
        )
        .unwrap();
        assert!(svg.contains("<svg"));
        let (w, h) = view_box(&svg).unwrap();
        assert!(w > 0. && h > 0.);
        assert!(super::svg(Kind::Mermaid, "not a diagram", &test_colours()).is_err());
    }

    #[test]
    fn drawings_open_nothing_outside_them() {
        let head =
            "<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink'>";
        let draw = |body: &str| svg(Kind::Svg, &format!("{head}{body}</svg>"), &test_colours());
        for href in [
            r"\\host\share\a.png",
            "//host/share/a.png",
            "C:/a.png",
            "a.png",
            "file:///a.png",
            "data:/../a.png",
            "#/../a.png",
        ] {
            for attr in ["href", "xlink:href"] {
                let out = draw(&format!("<image {attr}='{href}'/><rect/>")).unwrap();
                assert_eq!(out, format!("{head}<image {attr}=''/><rect/></svg>"));
            }
        }
        let inside = "<image href='data:image/png;base64,AAAA'/><use href='#a'/>";
        assert!(draw(inside).unwrap().contains(inside));
        // Written as an entity, in one piece and in two.
        for dtd in [
            r#"<!ENTITY i "<image href='C:/a.png'/>">"#,
            r#"<!ENTITY p "C:/a.png"><!ENTITY i "<image href='&p;'/>">"#,
        ] {
            let src =
                format!("<!DOCTYPE svg [{dtd}]><svg xmlns='http://www.w3.org/2000/svg'>&i;</svg>");
            if let Ok(out) = svg(Kind::Svg, &src, &test_colours()) {
                assert!(super::outside_links(&out).unwrap().is_empty(), "{out}");
            }
        }
    }

    #[test]
    fn svg_and_html_fences() {
        let lone = "<?xml version=\"1.0\"?>\n<svg width=\"10\" height=\"10\"></svg>\n";
        let t = format!("```html\n{lone}```\n```svg\n<svg/>\n```\n```html\n<p>hi</p>\n```\n");
        let kinds: Vec<_> = split(&t)
            .into_iter()
            .filter_map(|s| match s {
                Segment::Diagram { kind, .. } => Some(kind),
                Segment::Text(_) => None,
            })
            .collect();
        assert_eq!(kinds, [Kind::Svg, Kind::Svg, Kind::Html]);
        assert!(!is_svg("<svg></svg><p>after</p>"));
    }
}
