//! Math in Markdown: `$…$` in a line and `$$…$$` as a block, drawn as pictures.
//!
//! RaTeX (pure Rust, KaTeX's syntax and fonts) lays the formula out and writes an SVG with the
//! glyphs as outlines; GPUI rasterises it like a diagram. Layout and rasterising run on the
//! background executor, one batch at a time; until a picture is there, and for what cannot be
//! drawn, the source shows as text.
//!
//! The text is an agent's or a file's: a formula's source and bitmap are limited, the pictures
//! kept are limited by their bytes, and a formula that needs a font of the system stays text.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::text::{
    InlineElement, InlineRenderContext, MarkdownNode, MarkdownParseContext, MarkdownPlugin,
    markdown_ast,
};
use gpui_kit::*;
use ratex_font::FontId;
use ratex_layout::{LayoutOptions, layout, to_display_list};
use ratex_svg::{SvgOptions, render_to_svg};
use ratex_types::color::Color;
use ratex_types::display_item::DisplayItem;
use ratex_types::math_style::MathStyle;

use crate::linked_image::free;

/// Longest formula drawn, in bytes.
const MAX_SOURCE: usize = 4000;
/// SVG units per em. Rasterised at `SHARP` times that: 40 px per em, enough for chat text on a
/// 2x screen.
const EM: f64 = 20.;
/// Room around the formula in SVG units, for strokes and slanted glyphs.
const PAD: f64 = 1.;
/// Bitmap pixels per SVG unit; a large formula gets half.
const SHARP: f32 = 2.;
/// Biggest bitmap one formula may take, in bytes (RGBA). Above it the formula is rasterised at
/// half the sharpness, and stays text if that is still too big.
pub(crate) const MAX_BITMAP: usize = 2 * 1024 * 1024;
/// Longest side of a bitmap, px: GPUI's own limit.
const MAX_SIDE: f32 = 8192.;
/// Bytes of bitmaps kept. Formulas beyond it stay text while the others are on show.
pub(crate) const MAX_KEPT: usize = 32 * 1024 * 1024;
/// Formulas remembered, drawn or not, before those not shown lately are forgotten.
const MAX_ENTRIES: usize = 2000;
/// A formula drawn within this time is on show: it is never dropped to make room.
const ON_SHOW: Duration = Duration::from_secs(2);
#[cfg(test)]
const FLIGHT: usize = 8 * 1024 * 1024;
#[cfg(test)]
const SWEEP: Duration = Duration::from_millis(100);
#[cfg(test)]
const RETRY: Duration = Duration::from_secs(2);

/// A formula as SVG, with its size in em of the text around it.
#[derive(Debug)]
pub(crate) struct Formula {
    pub svg: String,
    pub w: f32,
    pub h: f32,
    /// From the top edge down to the baseline.
    pub baseline: f32,
    /// The bitmap's size in px.
    pub px: (f32, f32),
    /// What GPUI's SVG renderer is given to get there.
    scale: f32,
}

impl Formula {
    /// Bytes of its bitmap (RGBA).
    pub(crate) fn bytes(&self) -> usize {
        (self.px.0.ceil() * self.px.1.ceil() * 4.) as usize
    }
}

/// Why a formula stays text.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Refused {
    /// RaTeX cannot read it, or it is too long.
    Unread,
    /// Its bitmap would be too big.
    TooLarge,
    /// It has a character KaTeX's fonts lack; RaTeX would load a font of the system for it.
    Glyph,
}

/// Whether `$…$` in a line is math and not prices or shell variables. `before` and `after` are
/// the text around the node, `raw` its source with the dollar signs. As pandoc reads it, the
/// formula touches both dollar signs; and when in doubt it stays text.
fn reads_as_math(before: &str, raw: &str, after: &str) -> bool {
    let fence = raw.chars().take_while(|c| *c == '$').count();
    let Some(inner) = raw.get(fence..raw.len().saturating_sub(fence)) else {
        return false;
    };
    let touches = |c: Option<char>| c.is_some_and(|c| !c.is_whitespace());
    if !touches(inner.chars().next()) || !touches(inner.chars().next_back()) {
        return false;
    }
    // "5$-10$", "A$AP and Ke$ha".
    if before.ends_with(|c: char| c.is_alphanumeric()) {
        return false;
    }
    // "$5 and $10", "$HOME/$USER", "$foo=$bar", "${a}$(b)".
    if after.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '{' | '(')) {
        return false;
    }
    // "$1,000 vs 900$": a number, then plain words.
    let word = |w: &str| w.len() >= 2 && w.chars().all(|c| c.is_ascii_alphabetic());
    !(inner.starts_with(|c: char| c.is_ascii_digit()) && inner.split_whitespace().any(word))
}

/// Whether a `$$` block has its closing line. While a reply arrives it has none, and every
/// longer piece of it would be drawn and kept.
fn closed(raw: &str) -> bool {
    let fence = |l: &str| l.len() >= 2 && l.chars().all(|c| c == '$');
    let mut lines = raw.trim_end().lines();
    let (first, last) = (lines.next(), lines.next_back());
    let open = first.map_or(0, |l| l.trim().chars().take_while(|c| *c == '$').count());
    last.is_some_and(|l| fence(l.trim()) && l.trim().len() >= open)
}

/// The formula in `node`, if it is one that is drawn: a block (`block`) or math in a line.
/// `source` is the Markdown the node's place refers to.
fn claim<'a>(node: &'a markdown_ast::Node, source: &str, block: bool) -> Option<&'a str> {
    let place = node.position()?;
    let raw = source.get(place.start.offset..place.end.offset)?;
    let tex = match node {
        markdown_ast::Node::Math(m) if block => closed(raw).then_some(m.value.trim())?,
        markdown_ast::Node::InlineMath(m) if !block => {
            let before = source.get(..place.start.offset)?;
            let after = source.get(place.end.offset..)?;
            reads_as_math(before, raw, after).then_some(m.value.as_str())?
        }
        _ => return None,
    };
    valid(tex).then_some(tex)
}

/// Whether RaTeX can read `tex`.
fn valid(tex: &str) -> bool {
    tex.len() <= MAX_SOURCE
        && crate::diagram::caught(|| ratex_parser::parse(tex).is_ok()).unwrap_or(false)
}

/// Lays `tex` out in `colour` (r, g, b), as a block (`display`) or as part of a line.
pub(crate) fn formula(tex: &str, display: bool, colour: [u8; 3]) -> Result<Formula, Refused> {
    if tex.len() > MAX_SOURCE {
        return Err(Refused::Unread);
    }
    let nodes = ratex_parser::parse(tex).map_err(|_| Refused::Unread)?;
    let [r, g, b] = colour.map(|v| f32::from(v) / 255.);
    let options = LayoutOptions {
        style: if display {
            MathStyle::Display
        } else {
            MathStyle::Text
        },
        color: Color { r, g, b, a: 1. },
        ..Default::default()
    };
    let list = to_display_list(&layout(&nodes, &options));
    let (w, h) = (list.width, list.height + list.depth);
    if !(w > 0. && h > 0. && w.is_finite() && h.is_finite()) {
        return Err(Refused::Unread);
    }
    // Before anything is drawn: the size is known from the layout alone.
    let units = ((w * EM + 2. * PAD) as f32, (h * EM + 2. * PAD) as f32);
    let fits = |sharp: f32| {
        let (pw, ph) = (units.0 * sharp, units.1 * sharp);
        pw <= MAX_SIDE && ph <= MAX_SIDE && pw.ceil() * ph.ceil() * 4. <= MAX_BITMAP as f32
    };
    let sharp = [SHARP, SHARP / 2.]
        .into_iter()
        .find(|s| fits(*s))
        .ok_or(Refused::TooLarge)?;
    if !own_glyphs(&list.items) {
        return Err(Refused::Glyph);
    }
    let svg = render_to_svg(
        &list,
        &SvgOptions {
            font_size: EM,
            padding: PAD,
            embed_glyphs: true,
            ..Default::default()
        },
    );
    // A glyph RaTeX found no outline for is left as text, or as a picture from an emoji font:
    // the SVG renderer would look through the system's fonts for it.
    if svg.contains("<text") || svg.contains("<image") {
        return Err(Refused::Glyph);
    }
    Ok(Formula {
        svg,
        w: units.0 / EM as f32,
        h: units.1 / EM as f32,
        baseline: ((list.height * EM + PAD) / EM) as f32,
        px: (units.0 * sharp, units.1 * sharp),
        // The SVG gives its size in pt, 4/3 px each, and GPUI rasterises at twice its scale.
        scale: sharp * 0.75 / SMOOTH_SVG_SCALE_FACTOR,
    })
}

/// Whether KaTeX's fonts have every glyph of the formula. For one they lack RaTeX loads a font
/// of the system, whole, and keeps it.
fn own_glyphs(items: &[DisplayItem]) -> bool {
    let mut fonts = HashMap::new();
    items.iter().all(|item| {
        let DisplayItem::GlyphPath {
            font, char_code, ..
        } = item
        else {
            return true;
        };
        let Some(id) = FontId::parse(font) else {
            return false;
        };
        let bytes = fonts
            .entry(id)
            .or_insert_with(|| ratex_katex_fonts::ttf_bytes(&format!("KaTeX_{font}.ttf")));
        let ch = ratex_font::katex_ttf_glyph_char(id, *char_code);
        bytes
            .as_deref()
            .and_then(|b| ttf_parser::Face::parse(b, 0).ok())
            .is_some_and(|face| face.glyph_index(ch).is_some())
    })
}

#[derive(Clone)]
struct Picture {
    image: Arc<RenderImage>,
    w: f32,
    h: f32,
    baseline: f32,
}

/// Lays out and rasterises a formula. For a background thread; `None`: it stays text.
fn draw(tex: &str, display: bool, colour: [u8; 3], svgs: &SvgRenderer) -> Option<(Picture, usize)> {
    crate::diagram::caught(std::panic::AssertUnwindSafe(|| {
        let f = formula(tex, display, colour).ok()?;
        let image = svgs.render_single_frame(f.svg.as_bytes(), f.scale).ok()?;
        let size = image.size(0);
        let bytes = size.width.0.max(0) as usize * size.height.0.max(0) as usize * 4;
        // What was promised before it was drawn.
        let bytes = bytes.max(f.bytes());
        (bytes <= MAX_BITMAP).then_some((
            Picture {
                image,
                w: f.w,
                h: f.h,
                baseline: f.baseline,
            },
            bytes,
        ))
    }))
    .flatten()
}

/// A formula's source, whether it is a block, and its colour.
type Key = (SharedString, bool, [u8; 3]);

#[derive(Clone)]
enum Slot<T> {
    /// Being drawn.
    Pending,
    Ready(T),
    /// It stays text: it cannot be drawn, or there was no room for it.
    No,
}

struct Entry<T> {
    slot: Slot<T>,
    bytes: usize,
    used: Instant,
}

/// The formulas' pictures, limited by their bytes. What was asked for lately is on show and
/// stays; when those alone fill it, a new formula stays text.
struct Cache<T> {
    map: HashMap<Key, Entry<T>>,
    bytes: usize,
}

impl<T> Default for Cache<T> {
    fn default() -> Self {
        Cache {
            map: HashMap::new(),
            bytes: 0,
        }
    }
}

impl<T: Clone> Cache<T> {
    /// The formula's state, if it is known; it counts as shown at `now`.
    fn get(&mut self, key: &Key, now: Instant) -> Option<Slot<T>> {
        let e = self.map.get_mut(key)?;
        e.used = now;
        Some(e.slot.clone())
    }

    /// Notes that the formula is being drawn.
    fn pending(&mut self, key: Key, now: Instant) {
        let entry = Entry {
            slot: Slot::Pending,
            bytes: 0,
            used: now,
        };
        self.map.insert(key, entry);
    }

    /// Stores a finished formula (`None`: it stays text). Returns the pictures to free: those
    /// that made room, or the new one if there is none and it stays text.
    fn finish(&mut self, key: Key, drawn: Option<(T, usize)>, now: Instant) -> Vec<T> {
        let mut out = Vec::new();
        // Dropped while it was drawn: nothing shows it.
        if !matches!(self.map.get(&key), Some(e) if matches!(e.slot, Slot::Pending)) {
            out.extend(drawn.map(|d| d.0));
            return out;
        }
        let need = drawn.as_ref().map_or(0, |d| d.1);
        if self.bytes + need > MAX_KEPT || self.map.len() > MAX_ENTRIES {
            let mut old: Vec<(Instant, Key)> = self
                .map
                .iter()
                .filter(|(k, e)| **k != key && e.used + ON_SHOW <= now)
                .map(|(k, e)| (e.used, k.clone()))
                .collect();
            old.sort();
            for (_, k) in old {
                if self.bytes + need <= MAX_KEPT && self.map.len() <= MAX_ENTRIES {
                    break;
                }
                if let Some(e) = self.map.remove(&k) {
                    self.bytes -= e.bytes;
                    if let Slot::Ready(p) = e.slot {
                        out.push(p);
                    }
                }
            }
        }
        let (slot, bytes) = match drawn {
            Some((p, bytes)) if self.bytes + bytes <= MAX_KEPT => (Slot::Ready(p), bytes),
            Some((p, _)) => {
                out.push(p);
                (Slot::No, 0)
            }
            None => (Slot::No, 0),
        };
        self.bytes += bytes;
        let entry = Entry {
            slot,
            bytes,
            used: now,
        };
        self.map.insert(key, entry);
        out
    }
}

/// The pictures, and the formulas waiting to be drawn.
#[derive(Default)]
struct Kept {
    cache: Cache<Picture>,
    queue: Vec<Key>,
    /// Whether a task is drawing the queue.
    drawing: bool,
    #[cfg(test)]
    skew: Duration,
    #[cfg(test)]
    peak: usize,
}

impl Global for Kept {}

impl Kept {
    fn now(&self) -> Instant {
        #[cfg(test)]
        return Instant::now() + self.skew;
        #[cfg(not(test))]
        Instant::now()
    }
}

/// The formula's picture, if it is there. If it is not known yet it is drawn in the background,
/// and the windows are drawn again when it is done.
fn picture(tex: &SharedString, display: bool, colour: Hsla, cx: &mut App) -> Option<Picture> {
    let c = Rgba::from(colour);
    let colour = [c.r, c.g, c.b].map(|v| (v.clamp(0., 1.) * 255.).round() as u8);
    let key = (tex.clone(), display, colour);
    let kept = cx.default_global::<Kept>();
    let now = kept.now();
    match kept.cache.get(&key, now) {
        Some(Slot::Ready(p)) => return Some(p),
        Some(_) => return None,
        None => {}
    }
    kept.cache.pending(key.clone(), now);
    kept.queue.push(key);
    if !std::mem::replace(&mut kept.drawing, true) {
        draw_queue(cx);
    }
    None
}

/// Draws what is queued, batch after batch, until nothing is left.
fn draw_queue(cx: &mut App) {
    let svgs = cx.svg_renderer();
    cx.spawn(async move |cx| {
        loop {
            let batch = cx.update(|cx| {
                let kept = cx.global_mut::<Kept>();
                kept.drawing = !kept.queue.is_empty();
                std::mem::take(&mut kept.queue)
            });
            if batch.is_empty() {
                return;
            }
            let svgs = svgs.clone();
            let drawn = cx
                .background_executor()
                .spawn(async move {
                    batch
                        .into_iter()
                        .map(|key| {
                            let drawn = draw(&key.0, key.1, key.2, &svgs);
                            (key, drawn)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            cx.update(|cx| {
                let now = cx.global::<Kept>().now();
                #[cfg(test)]
                {
                    let flight: usize =
                        drawn.iter().filter_map(|d| d.1.as_ref()).map(|d| d.1).sum();
                    let kept = cx.global_mut::<Kept>();
                    kept.peak = kept.peak.max(kept.cache.bytes + flight);
                }
                for (key, drawn) in drawn {
                    for p in cx.global_mut::<Kept>().cache.finish(key, drawn, now) {
                        free(p.image, cx);
                    }
                }
                cx.refresh_windows();
            });
        }
    })
    .detach();
}

/// Reads math in Markdown and draws it. One for formulas in a line, one for blocks.
pub(crate) struct Math {
    block: bool,
}

impl Math {
    pub(crate) fn inline() -> Self {
        Math { block: false }
    }

    pub(crate) fn block() -> Self {
        Math { block: true }
    }
}

impl MarkdownPlugin for Math {
    fn is_block(&self) -> bool {
        self.block
    }

    fn name(&self) -> &str {
        if self.block { "math-block" } else { "math" }
    }

    fn parse(
        &self,
        node: &markdown_ast::Node,
        cx: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        let tex = claim(node, cx.source(), self.block)?;
        let raw = cx.node_source(node).unwrap_or_default().to_owned();
        Some(
            MarkdownNode::new(self.name().to_owned(), SharedString::from(tex.to_owned()))
                // Shown until the picture is there, and if there is none.
                .text(raw.clone())
                .markdown(raw),
        )
    }

    fn render(&self, node: &MarkdownNode, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let style = window.text_style();
        let size = style.font_size.to_pixels(window.rem_size());
        let drawn = node
            .data::<SharedString>()
            .and_then(|tex| picture(tex, true, style.color, cx));
        match drawn {
            Some(p) => div()
                .w_full()
                .flex()
                .justify_center()
                .child(
                    img(ImageSource::Render(p.image))
                        .w(size * p.w)
                        .h(size * p.h)
                        .max_w_full()
                        .object_fit(ObjectFit::Contain),
                )
                .into_any_element(),
            None => node.as_markdown().to_owned().into_any_element(),
        }
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        context: &InlineRenderContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<InlineElement> {
        let tex = node.data::<SharedString>()?;
        let p = picture(tex, false, context.text_style().color, cx)?;
        let size = context.font_size();
        Some(
            InlineElement::new(
                img(ImageSource::Render(p.image))
                    .w(size * p.w)
                    .h(size * p.h),
            )
            .with_baseline(size * p.baseline),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gpui_kit::component::text::markdown_ast::Node;
    use gpui_kit::{SharedString, TestAppContext};

    use super::{
        Cache, FLIGHT, Kept, Key, MAX_BITMAP, MAX_KEPT, MAX_SOURCE, ON_SHOW, RETRY, Refused, SWEEP,
        Slot, claim, draw, formula, picture, valid,
    };

    /// The formulas Bunshn draws in `source`, read as the chat reads Markdown: whether each is a
    /// block, and its TeX.
    fn maths(source: &str) -> Vec<(bool, String)> {
        fn walk(node: &Node, source: &str, out: &mut Vec<(bool, String)>) {
            for block in [false, true] {
                if let Some(tex) = claim(node, source, block) {
                    out.push((block, tex.to_owned()));
                }
            }
            for child in node.children().into_iter().flatten() {
                walk(child, source, out);
            }
        }
        // As gpui-kit's Markdown view sets it.
        let mut options = markdown::ParseOptions::gfm();
        options.constructs.math_text = true;
        options.constructs.math_flow = true;
        let root = markdown::to_mdast(source, &options).expect("markdown");
        let mut out = Vec::new();
        walk(&root, source, &mut out);
        out
    }

    fn inline(source: &str) -> Vec<String> {
        let found = maths(source);
        assert!(found.iter().all(|(block, _)| !block), "{found:?}");
        found.into_iter().map(|(_, tex)| tex).collect()
    }

    /// Markdown, and the formulas drawn in its lines. Every case of the two reviews is a row.
    const DOLLARS: &[(&str, &[&str])] = &[
        // Math.
        ("so $x^2$ and $E = mc^2$.", &["x^2", "E = mc^2"]),
        ("($a+b$), $\\alpha$, $n$-th", &["a+b", "\\alpha", "n"]),
        ("$2 + 2 = 4$", &["2 + 2 = 4"]),
        ("**bold $x_1$**", &["x_1"]),
        ("$2x$", &["2x"]),
        // On one line with two dollar signs, spaces or not.
        ("$$ x $$", &["x"]),
        ("so $$E = mc^2$$ holds", &["E = mc^2"]),
        // Beside letters that are not ASCII.
        ("设$x$为实数", &["x"]),
        ("関数$f$は", &["f"]),
        ("$x$는", &["x"]),
        // An ending after it.
        ("the $n$th term", &["n"]),
        ("the $1$st, $2$nd and $3$rd", &["1", "2", "3"]),
        ("all $x$s", &["x"]),
        // TeX in it: no price, no variable, whatever stands beside it.
        ("CO$_2$", &["_2"]),
        ("H$_2$O", &["_2"]),
        ("90$^\\circ$", &["^\\circ"]),
        ("$0 \\text{ if } x < 0$", &["0 \\text{ if } x < 0"]),
        ("$2 \\pi r dr$", &["2 \\pi r dr"]),
        // Prices.
        ("$5 and $10", &[]),
        ("between $5$10", &[]),
        ("$1,000 vs 900$", &[]),
        ("5$-10$", &[]),
        ("$5 mg$", &[]),
        ("$3 dx$", &[]),
        // Shell variables and names.
        ("$HOME/$USER", &[]),
        ("$HOME:$PATH", &[]),
        ("$foo=$bar", &[]),
        ("$env:A=$env:B", &[]),
        ("A$AP and Ke$ha", &[]),
        ("${a}${b}", &[]),
        ("$a$(b)", &[]),
        ("$a$_b", &[]),
        ("$a=$s", &[]),
        ("https://example.com/?a=$b&c=$d", &[]),
        // The formula touches both dollar signs.
        ("$ x $", &[]),
        ("$x $ and $ y$", &[]),
        // Code and escapes.
        ("`$x$` and \\$x\\$ and \\$5 or $y$", &["y"]),
        ("```sh\necho $a$b\n```", &[]),
        ("    $x$", &[]),
        // What RaTeX cannot read.
        ("$\\frac{a}{$ and $\\notacommand{x}$", &[]),
        // Wrong, and left so: rare.
        ("costs $5/$ x", &["5/"]),
        ("$FOO-$", &["FOO-"]),
    ];

    #[test]
    fn the_dollar_rules() {
        let wrong: Vec<_> = DOLLARS
            .iter()
            .map(|(text, math)| (*text, inline(text), *math))
            .filter(|(_, found, math)| found != math)
            .map(|(text, found, math)| format!("{text:?}: drew {found:?}, not {math:?}"))
            .collect();
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn a_block_is_read_once_it_is_closed() {
        let block = "$$\n\\int_0^1 x^2\\,dx = \\frac{1}{3}\n$$";
        assert_eq!(
            maths(&format!("Before\n\n{block}\n\nAfter")),
            [(true, r"\int_0^1 x^2\,dx = \frac{1}{3}".to_owned())]
        );
        assert_eq!(maths("$$$\nx\n$$$"), [(true, "x".to_owned())]);
        // A longer fence is not closed by a shorter one.
        assert_eq!(maths("$$$\nx\n$$"), []);
        assert_eq!(maths("```sh\n$$\nx\n$$\n```"), []);
    }

    #[test]
    fn a_block_in_a_quote_or_a_list_is_read() {
        assert_eq!(maths("> $$\n> x\n> $$"), [(true, "x".to_owned())]);
        assert_eq!(maths("> > $$\n> > x\n> > $$\n"), [(true, "x".to_owned())]);
        assert_eq!(maths("- item\n\n  $$\n  x\n  $$"), [(true, "x".to_owned())]);
        // Still arriving.
        assert_eq!(maths("> $$\n> x\n> $"), []);
        assert_eq!(maths("> $$\n> x"), []);
    }

    #[test]
    fn a_block_that_is_still_arriving_is_not_drawn() {
        let reply = "The sum:\n\n$$\n\\sum_{i=1}^{n} i = \\frac{n(n+1)}{2}\n$$\n\nDone.";
        let closes = reply.find("\n$$\n\nDone").unwrap() + 3;
        let mut drawn = std::collections::HashSet::new();
        for end in (0..=reply.len()).filter(|i| reply.is_char_boundary(*i)) {
            let found = maths(&reply[..end]);
            if end < closes {
                assert_eq!(found, [], "after {:?}", &reply[..end]);
            }
            drawn.extend(found);
        }
        // One formula for the whole reply, not one for each piece of it.
        assert_eq!(drawn.len(), 1, "{drawn:?}");
    }

    /// A window's frame: it asks for these formulas. Returns how many have their picture.
    fn frame(cx: &mut TestAppContext, texs: &[SharedString]) -> usize {
        cx.update(|cx| {
            texs.iter()
                .filter(|tex| picture(tex, false, gpui_kit::black(), cx).is_some())
                .count()
        })
    }

    /// Lets the queue run until it is done. Whenever it waits, the windows draw: `shown`.
    fn settle(cx: &mut TestAppContext, shown: &[SharedString]) {
        for _ in 0..500 {
            cx.run_until_parked();
            if !cx.update(|cx| cx.default_global::<Kept>().drawing) {
                return;
            }
            cx.executor().advance_clock(SWEEP);
            frame(cx, shown);
        }
        panic!("the queue does not end");
    }

    /// Time passes with nothing drawn.
    fn later(cx: &mut TestAppContext, time: Duration) {
        cx.update(|cx| cx.default_global::<Kept>().skew += time);
        cx.executor().advance_clock(time);
    }

    /// `n` formulas of nearly 2 MB each, all different, from `first` on.
    fn big(first: usize, n: usize) -> Vec<SharedString> {
        (first..first + n)
            .map(|i| SharedString::from(format!(r"\rule{{25.{i:03}em}}{{12em}}")))
            .collect()
    }

    /// How many of them fit in the cache.
    fn fit() -> usize {
        MAX_KEPT / formula(&big(0, 1)[0], false, [0, 0, 0]).unwrap().bytes()
    }

    #[gpui_kit::test]
    fn a_long_message_never_has_more_in_memory_than_fits(cx: &mut TestAppContext) {
        // 3 KB of message; 233 MB of pictures when the whole queue was drawn before any was
        // stored.
        let all = big(0, 120);
        frame(cx, &all);
        settle(cx, &all);
        let (peak, kept) = cx.update(|cx| {
            let kept = cx.default_global::<Kept>();
            (kept.peak, kept.cache.bytes)
        });
        assert!(peak <= MAX_KEPT + FLIGHT, "{} MB at once", peak >> 20);
        assert!(kept <= MAX_KEPT, "{} MB kept", kept >> 20);
        // What fits is drawn, the rest stays text.
        assert_eq!(frame(cx, &all), fit());
    }

    #[gpui_kit::test]
    fn a_formula_without_room_is_tried_again(cx: &mut TestAppContext) {
        let (first, second) = (big(0, fit()), big(500, 10));
        let both = [first.clone(), second.clone()].concat();
        frame(cx, &both);
        settle(cx, &both);
        assert_eq!(frame(cx, &first), first.len());
        assert_eq!(frame(cx, &second), 0, "no room beside what is on show");
        // Asked again at once, it is not drawn again: that would be every frame.
        settle(cx, &both);
        assert_eq!(frame(cx, &second), 0);
        // The first are scrolled away. Later the second get their pictures.
        later(cx, RETRY);
        frame(cx, &second);
        settle(cx, &second);
        assert_eq!(frame(cx, &second), second.len());
        // And the first again when they are scrolled back and the second away.
        later(cx, RETRY);
        frame(cx, &first);
        settle(cx, &first);
        assert_eq!(frame(cx, &first), first.len());
        let kept = cx.update(|cx| cx.default_global::<Kept>().cache.bytes);
        assert!(kept <= MAX_KEPT, "{} MB kept", kept >> 20);
    }

    #[gpui_kit::test]
    fn a_still_window_keeps_its_pictures(cx: &mut TestAppContext) {
        let (still, other) = (big(0, fit()), big(500, fit()));
        frame(cx, &still);
        settle(cx, &still);
        assert_eq!(frame(cx, &still), still.len());
        // Nothing draws the first window for a while. Then another window shows as many: when
        // room is looked for, both draw.
        later(cx, Duration::from_secs(60));
        let both = [still.clone(), other.clone()].concat();
        frame(cx, &other);
        settle(cx, &both);
        assert_eq!(frame(cx, &still), still.len());
        assert_eq!(frame(cx, &other), 0);
    }

    #[test]
    fn what_is_no_formula_stays_text() {
        assert!(valid(r"\int_0^1 x^2\,dx = \frac{1}{3}"));
        assert!(!valid(r"\frac{a}{"));
        assert!(!valid(r"\notacommand{x}"));
        assert!(!valid(&"x".repeat(MAX_SOURCE + 1)));
        assert_eq!(
            inline(r"$\frac{a}{$ and $\notacommand{x}$"),
            [] as [&str; 0]
        );
        assert_eq!(
            formula(r"\frac{a}{", false, [0, 0, 0]).err(),
            Some(Refused::Unread)
        );
        assert_eq!(formula("", false, [0, 0, 0]).err(), Some(Refused::Unread));
    }

    #[test]
    fn a_formula_becomes_a_picture_with_its_baseline() {
        let f = formula(r"\frac{a}{b}", false, [10, 20, 30]).expect("drawn");
        assert!(f.svg.starts_with("<svg"), "{:.40}", f.svg);
        // Outlines, not text that needs KaTeX's fonts installed.
        assert!(f.svg.contains("<path") && !f.svg.contains("<text"));
        assert!(f.svg.contains("10,20,30"));
        // A fraction goes below the baseline.
        assert!(f.w > 0. && f.baseline > 0. && f.baseline < f.h);
        // A block is set larger.
        let block = formula(r"\frac{a}{b}", true, [0, 0, 0]).expect("drawn");
        assert!(block.h > f.h);
    }

    #[test]
    fn a_formula_with_a_huge_bitmap_stays_text() {
        // 19 bytes of source; 256 MB of bitmap before there was a limit.
        assert_eq!(
            formula(r"\rule{400em}{400em}", false, [0, 0, 0]).err(),
            Some(Refused::TooLarge)
        );
        assert_eq!(
            formula(&"x".repeat(MAX_SOURCE), false, [0, 0, 0]).err(),
            Some(Refused::TooLarge)
        );
        // A big one is drawn less sharp.
        let small = formula(r"\rule{2em}{2em}", false, [0, 0, 0]).expect("drawn");
        let big = formula(r"\rule{30em}{12em}", false, [0, 0, 0]).expect("drawn");
        assert!((small.px.0 / small.w - 40.).abs() < 0.01, "{:?}", small.px);
        assert!((big.px.0 / big.w - 20.).abs() < 0.01, "{:?}", big.px);
        for f in [&small, &big] {
            assert!(f.bytes() <= MAX_BITMAP, "{} bytes", f.bytes());
        }
    }

    #[test]
    fn a_formula_that_needs_a_font_of_the_system_stays_text() {
        for tex in [r"\text{価格}", "µ", "😀", r"\text{ا}", r"x + \text{한}"] {
            assert_eq!(
                formula(tex, false, [0, 0, 0]).err(),
                Some(Refused::Glyph),
                "{tex}"
            );
        }
        assert!(formula(r"\mu + \text{price}", false, [0, 0, 0]).is_ok());
    }

    #[test]
    fn ordinary_formulas_need_no_other_font() {
        for tex in [
            r"\frac{-b \pm \sqrt{b^2-4ac}}{2a}",
            r"\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}",
            r"\sum_{i=1}^{n} i^2 \prod_{k} a_k \lim_{x \to 0} \frac{\sin x}{x}",
            r"\begin{pmatrix} a & b \\ c & d \end{pmatrix} \begin{cases} 1 & x > 0 \\ 0 & \text{otherwise} \end{cases}",
            r"\mathbb{R} \mathcal{L} \mathfrak{g} \mathbf{x} \mathrm{d} \mathsf{A} \mathtt{b} \mathscr{F} \boldsymbol{\beta}",
            r"\vec{v} \hat{x} \bar{y} \tilde{z} \dot{q} \overline{AB} \underbrace{a+b}_{n} \overbrace{c}^{m}",
            r"\left( \frac{a}{b} \right) \left\{ \left[ \Bigg| \frac{\frac{a}{b}}{\frac{c}{d}} \Bigg| \right] \right\}",
            r"\sqrt[3]{x} \binom{n}{k} x' f'' \leq \geq \neq \approx \equiv \sim \propto \ll \gg",
            r"\alpha \beta \gamma \Gamma \Delta \Omega \varepsilon \vartheta \hbar \ell \partial \nabla \infty",
            r"\forall \exists \in \notin \subset \subseteq \cup \cap \emptyset \land \lor \neg",
            r"\to \rightarrow \Rightarrow \iff \mapsto \leftarrow \uparrow \times \cdot \div \oplus \otimes",
            r"\text{if } x > 0,\ \text{it's a-b (c)!} \quad 50\% \ \$5 \ \& \ \ldots \cdots \dagger \angle \triangle",
            r"\oint \iint \bigcup \bigcap \bigoplus \coprod \langle x \rangle \lfloor y \rfloor \lceil z \rceil \| w \|",
        ] {
            let f = formula(tex, true, [0, 0, 0]);
            assert!(f.is_ok(), "{tex}: {:?}", f.err());
        }
    }

    #[gpui_kit::test]
    fn the_bitmap_is_as_big_as_promised(cx: &mut TestAppContext) {
        let svgs = cx.update(|cx| cx.svg_renderer());
        for tex in [r"\frac{-b \pm \sqrt{b^2-4ac}}{2a}", r"\rule{30em}{12em}"] {
            let f = formula(tex, true, [0, 0, 0]).expect("laid out");
            let (p, bytes) = draw(tex, true, [0, 0, 0], &svgs).expect("drawn");
            let size = p.image.size(0);
            // 40 px per em (20 for a big one), not the 53 the SVG's pt would give.
            assert!(
                (size.width.0 as f32 - f.px.0).abs() <= 1.
                    && (size.height.0 as f32 - f.px.1).abs() <= 1.,
                "{tex}: {size:?} for {:?}",
                f.px
            );
            assert!(bytes <= MAX_BITMAP);
        }
        // Four of them were 1 GB.
        assert!(draw(r"\rule{400em}{400em}", false, [0, 0, 0], &svgs).is_none());
    }

    fn key(n: usize) -> Key {
        (SharedString::from(format!("x_{{{n}}}")), false, [0, 0, 0])
    }

    /// Asks for formula `n` as a frame does, and finishes it at once with `bytes` of picture.
    fn show(cache: &mut Cache<usize>, n: usize, bytes: usize, now: Instant) -> Vec<usize> {
        if cache.get(&key(n), now).is_some() {
            return Vec::new();
        }
        cache.pending(key(n), now);
        cache.finish(key(n), Some((n, bytes)), now)
    }

    #[test]
    fn what_a_frame_shows_is_never_dropped() {
        // More formulas in one message than fit: 301 small ones emptied the cache on every
        // frame before.
        let each = MAX_KEPT / 300;
        let mut cache = Cache::default();
        let start = Instant::now();
        let mut freed = Vec::new();
        for frame in 0..5 {
            let now = start + Duration::from_millis(16 * frame);
            for n in 0..400 {
                freed.extend(show(&mut cache, n, each, now));
            }
        }
        // Those without room stay text; no picture that is on show was dropped for them.
        assert!(freed.iter().all(|n| *n >= 300), "dropped {freed:?}");
        assert!(freed.len() <= 100, "{} freed", freed.len());
        assert!(cache.bytes <= MAX_KEPT);
        let now = start + Duration::from_millis(80);
        assert!(matches!(cache.get(&key(0), now), Some(Slot::Ready(0))));
        assert!(matches!(cache.get(&key(399), now), Some(Slot::No)));
    }

    #[test]
    fn what_is_no_longer_shown_makes_room() {
        let each = MAX_KEPT / 300;
        let mut cache = Cache::default();
        let start = Instant::now();
        for n in 0..300 {
            show(&mut cache, n, each, start);
        }
        // Another chat, later: the old pictures go, oldest first, and only as many as needed.
        let later = start + ON_SHOW;
        let freed: Vec<usize> = (300..310)
            .flat_map(|n| show(&mut cache, n, each, later))
            .collect();
        assert_eq!(freed.len(), 10, "{freed:?}");
        assert!(freed.iter().all(|n| *n < 300));
        assert!(cache.bytes <= MAX_KEPT);
        assert!(matches!(
            cache.get(&key(309), later),
            Some(Slot::Ready(309))
        ));
        // One that was dropped while it was drawn is not kept.
        let mut cache: Cache<usize> = Cache::default();
        assert_eq!(cache.finish(key(1), Some((1, each)), start), [1]);
        assert_eq!(cache.bytes, 0);
    }
}
