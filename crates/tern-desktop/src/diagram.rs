//! Mermaid and PlantUML fences in chat messages, drawn as images.
//!
//! A finished message is split into markdown and diagram segments. Each diagram renders to SVG on
//! the background executor (`mermaid-rs-renderer`, `plantuml-core`; pure Rust, no browser) and is
//! shown through GPUI's SVG image path. Results are cached by source and theme.

use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    clipboard::Clipboard,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::TernApp;
use crate::theme::{self, Palette};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Mermaid,
    PlantUml,
    Svg,
    /// Drawn by a hidden webview (`html.rs`).
    Html,
}

impl Kind {
    fn from_info(info: &str) -> Option<Kind> {
        let lang = info.split_whitespace().next()?.to_ascii_lowercase();
        match lang.as_str() {
            "mermaid" | "mmd" => Some(Kind::Mermaid),
            "plantuml" | "puml" | "uml" => Some(Kind::PlantUml),
            "svg" => Some(Kind::Svg),
            "html" | "htm" => Some(Kind::Html),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Kind::Mermaid => "Mermaid",
            Kind::PlantUml => "PlantUML",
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
                    // An HTML fence that only holds an SVG is drawn natively.
                    let kind = if kind == Kind::Html && is_svg(src) {
                        Kind::Svg
                    } else {
                        kind
                    };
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

pub type Cache = std::cell::RefCell<HashMap<u64, State>>;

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

    /// A PlantUML `<style>` block; the diagram's own styles come after it and win.
    fn plantuml(&self) -> String {
        let Colours {
            fg,
            muted_fg,
            node,
            border,
            soft,
            primary,
            ..
        } = self;
        format!(
            "<style>\nroot {{\n BackgroundColor transparent\n FontColor {fg}\n LineColor {muted_fg}\n FontName {sans}\n FontSize {size}\n}}\n\
             element {{\n BackgroundColor {node}\n LineColor {border}\n}}\n\
             note {{\n BackgroundColor {soft}\n LineColor {border}\n}}\n\
             arrow {{\n LineColor {muted_fg}\n}}\n\
             title {{\n FontColor {fg}\n}}\n\
             activity {{\n diamond {{\n  BackgroundColor {soft}\n }}\n}}\n\
             circle {{\n BackgroundColor {primary}\n}}\n</style>\n",
            sans = self.font,
            size = theme::text::LG,
        )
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
        Kind::PlantUml => {
            let style = colours.plantuml();
            let src = match src.trim_start().strip_prefix("@start") {
                // Keep the `@startxxx` line, then the theme.
                Some(_) => {
                    let src = src.trim_start();
                    let (first, rest) = src.split_once('\n').unwrap_or((src, ""));
                    format!("{first}\n{style}{rest}")
                }
                None => format!("@startuml\n{style}{src}\n@enduml\n"),
            };
            plantuml_core::render(&src).map_err(|e| format!("{e:?}"))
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

/// The diagram as SVG.
fn svg(kind: Kind, src: &str, colours: &Colours) -> Result<String, String> {
    match std::panic::catch_unwind(|| to_svg(kind, src, colours)) {
        Ok(r) => r,
        Err(_) => Err("the renderer crashed on this diagram".into()),
    }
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

impl TernApp {
    /// Markdown with Mermaid and PlantUML fences drawn as diagrams.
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
            return crate::timeline::markdown(ElementId::Name(id.into()), text, pal)
                .into_any_element();
        }
        let mut col = div().flex().flex_col().gap(px(10.));
        for (i, seg) in segments.into_iter().enumerate() {
            col = col.child(match seg {
                Segment::Text(t) => {
                    crate::timeline::markdown(ElementId::Name(format!("{id}-{i}").into()), t, pal)
                        .into_any_element()
                }
                Segment::Diagram { kind, lang, src } => {
                    self.render_diagram(format!("{id}-{i}"), kind, lang, src, pal, cx)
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
                app.diagrams.borrow_mut().insert(k, state);
                cx.notify();
            });
        })
        .detach();
    }

    fn render_diagram(
        &self,
        id: String,
        kind: Kind,
        lang: &str,
        src: &str,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colours = Colours::of(pal, cx.theme().is_dark());
        // Room left for the image inside the card.
        let avail = (self.chat_w - 48.).max(120.);
        // HTML is laid out at the card's width, in 50px steps so resizing rarely redraws.
        let html_w = ((avail / 50.).floor() * 50.).clamp(200., 1550.);
        let k = match kind {
            Kind::Html => key(kind, &format!("{src}\0{html_w}"), &colours),
            _ => key(kind, src, &colours),
        };
        let state = self.diagrams.borrow().get(&k).cloned();
        let state = match state {
            Some(s) => s,
            None if kind == Kind::Html => {
                self.diagrams.borrow_mut().insert(k, State::Pending);
                self.request_html(k, src, html_w, &colours, cx);
                State::Pending
            }
            None => {
                self.diagrams.borrow_mut().insert(k, State::Pending);
                let src = src.to_owned();
                let colours = colours.clone();
                let svgs = cx.svg_renderer();
                cx.spawn(async move |this, cx| {
                    let state = cx
                        .background_executor()
                        .spawn(async move { render(kind, &src, &colours, &svgs) })
                        .await;
                    let _ = this.update(cx, |app, cx| {
                        app.diagrams.borrow_mut().insert(k, state);
                        cx.notify();
                    });
                })
                .detach();
                State::Pending
            }
        };
        let header = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(12.))
            .py(px(6.))
            .text_size(px(theme::text::XS))
            .text_color(pal.muted_fg)
            .child(div().flex_1().child(kind.label()))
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
                div()
                    .flex()
                    .justify_center()
                    .px(px(12.))
                    .pb(px(12.))
                    .child(
                        img(ImageSource::Render(image))
                            .w(px(w * fit))
                            .h(px(h * fit)),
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
                    &format!("```{lang}\n{src}```"),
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

#[cfg(test)]
mod tests {
    use super::{Colours, Kind, Segment, is_svg, split, svg, view_box};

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
                Segment::Text("\nAfter\n```rust\nlet x = 1;\n```\n"),
                Segment::Diagram {
                    kind: Kind::PlantUml,
                    lang: "puml",
                    src: "A -> B\n",
                },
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
    fn renders_both_kinds() {
        for (kind, src) in [
            (Kind::Mermaid, "sequenceDiagram\n  A->>B: hi\n"),
            (Kind::PlantUml, "class Car\nCar *-- Wheel\n"),
        ] {
            let svg = svg(kind, src, &test_colours()).unwrap();
            assert!(svg.contains("<svg"), "{kind:?}");
            let (w, h) = view_box(&svg).unwrap();
            assert!(w > 0. && h > 0., "{kind:?}");
        }
        assert!(svg(Kind::Mermaid, "not a diagram", &test_colours()).is_err());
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
