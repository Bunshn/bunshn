//! Math in Markdown: `$…$` in a line and `$$…$$` as a block, drawn as pictures.
//!
//! RaTeX (pure Rust, KaTeX's syntax and fonts) lays the formula out and writes an SVG with the
//! glyphs as outlines; GPUI rasterises it like a diagram. Layout and rasterising run on the
//! background executor, one batch at a time; until a picture is there, and for what cannot be
//! drawn, the source shows as text.
//!
//! The text is an agent's or a file's: a formula's source and bitmap are limited, the pictures
//! kept and those being drawn are limited by their bytes, and a formula that needs a font of the
//! system stays text.

use std::collections::{HashMap, VecDeque};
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
/// Formulas remembered, drawn or not, before a sweep forgets those no window shows.
const MAX_ENTRIES: usize = 2000;
/// Formulas laid out in one chunk, and the bytes of bitmaps one chunk may rasterise before it is
/// stored: what is in memory beside the pictures kept.
const CHUNK: usize = 32;
const FLIGHT: usize = 8 * 1024 * 1024;
/// A sweep waits until the window that wants room has drawn again, at most `LATE` (it may be
/// hidden by then), and then `SWEEP` for the other windows: so each marks the formulas it shows.
const SWEEP: Duration = Duration::from_millis(100);
const LATE: Duration = Duration::from_secs(1);
/// After this a formula that found no room is tried again.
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
/// the text around the node, `raw` its source with the dollar signs. When in doubt it stays
/// text. The rows of `the_dollar_rules` in the tests are the rule.
fn reads_as_math(before: &str, raw: &str, after: &str) -> bool {
    let fence = raw.chars().take_while(|c| *c == '$').count();
    let Some(inner) = raw.get(fence..raw.len().saturating_sub(fence)) else {
        return false;
    };
    // As pandoc reads `$…$`: the formula touches both dollar signs. `$$ x $$` need not.
    let touches = |c: Option<char>| c.is_some_and(|c| !c.is_whitespace());
    if fence == 1 && !(touches(inner.chars().next()) && touches(inner.chars().next_back())) {
        return false;
    }
    let tex = inner.trim();
    let glued = |s: &str| s.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
    let word = |w: &str| w.len() >= 2 && w.chars().all(|c| c.is_ascii_alphabetic());
    // "$$HOME/$$USER", "pid $$ and $$".
    if fence > 1 {
        return !glued(after) && !word(tex);
    }
    // "^a$|^b$": a regular expression has `^` in the word before the dollar sign.
    if before
        .rsplit(char::is_whitespace)
        .next()
        .is_some_and(|w| w.contains('^'))
    {
        return false;
    }
    // TeX in it: no price, no variable. "CO$_2$", "90$^\circ$", "$2 \pi r dr$". But
    // "$HOME\to$x" is a path: a name, and a command at its end.
    let command = |t: &str| !t.is_empty() && t.chars().all(|c| c.is_ascii_alphabetic());
    let path = tex.starts_with(|c: char| c.is_ascii_alphabetic())
        && tex.rsplit_once('\\').is_some_and(|(_, end)| command(end));
    if (tex.contains(['\\', '^']) || tex.starts_with('_')) && !path {
        return true;
    }
    // The neighbours, ASCII only: "设$x$为实数" is math.
    // "5$-10$", "A$AP and Ke$ha".
    if before.ends_with(|c: char| c.is_ascii_alphanumeric()) {
        return false;
    }
    // "$5 and $10", "$HOME/$USER", "$foo=$bar", "${a}$(b)"; but "the $n$th term", "$x$s".
    let ending = ["th", "st", "nd", "rd", "s"]
        .iter()
        .any(|e| after.strip_prefix(e).is_some_and(|rest| !glued(rest)));
    let plain = tex.chars().all(|c| c.is_ascii_alphanumeric());
    if (glued(after) || after.starts_with(['{', '('])) && !(ending && plain) {
        return false;
    }
    // "$1,000 vs 900$": a number, then plain words.
    !(tex.starts_with(|c: char| c.is_ascii_digit()) && tex.split_whitespace().any(word))
}

/// Whether a `$$` block has its closing line. While a reply arrives it has none, and every
/// longer piece of it would be drawn and kept.
fn closed(raw: &str) -> bool {
    // In a quote the closing line reads "> $$".
    let bare = |l: &str| {
        l.trim()
            .trim_start_matches(|c: char| c == '>' || c.is_whitespace())
            .len()
    };
    let fence = |l: &str| {
        let l = l
            .trim()
            .trim_start_matches(|c: char| c == '>' || c.is_whitespace());
        l.len() >= 2 && l.chars().all(|c| c == '$')
    };
    let mut lines = raw.trim_end().lines();
    let (first, last) = (lines.next(), lines.next_back());
    let open = first.map_or(0, |l| l.trim().chars().take_while(|c| *c == '$').count());
    last.is_some_and(|l| fence(l) && bare(l) >= open)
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

/// What became of a formula in a chunk.
enum Outcome<T> {
    /// Its picture and the bytes of it.
    Drawn(T, usize),
    /// It cannot be drawn.
    No,
    /// There is no room for it: it was not rasterised.
    Wait,
    /// The chunk was full: it goes back into the queue.
    Later,
}

/// Lays out the formulas of a chunk and rasterises those there is `room` for (bytes), up to
/// `FLIGHT` bytes of them. For a background thread.
fn draw_chunk(
    batch: Vec<Key>,
    mut room: usize,
    svgs: &SvgRenderer,
) -> Vec<(Key, Outcome<Picture>)> {
    let mut flight = 0;
    let mut out = Vec::with_capacity(batch.len());
    for key in batch {
        if flight >= FLIGHT {
            out.push((key, Outcome::Later));
            continue;
        }
        let outcome = crate::diagram::caught(std::panic::AssertUnwindSafe(|| {
            let Ok(f) = formula(&key.0, key.1, key.2) else {
                return Outcome::No;
            };
            if f.bytes() > room {
                return Outcome::Wait;
            }
            if flight > 0 && flight + f.bytes() > FLIGHT {
                return Outcome::Later;
            }
            let Ok(image) = svgs.render_single_frame(f.svg.as_bytes(), f.scale) else {
                return Outcome::No;
            };
            let size = image.size(0);
            let bytes = size.width.0.max(0) as usize * size.height.0.max(0) as usize * 4;
            // What was promised before it was drawn.
            if bytes > MAX_BITMAP {
                return Outcome::No;
            }
            let picture = Picture {
                image,
                w: f.w,
                h: f.h,
                baseline: f.baseline,
            };
            Outcome::Drawn(picture, bytes.max(f.bytes()))
        }))
        .unwrap_or(Outcome::No);
        match &outcome {
            Outcome::Drawn(_, bytes) => {
                room = room.saturating_sub(*bytes);
                flight += bytes;
            }
            Outcome::Later => flight = FLIGHT,
            _ => {}
        }
        out.push((key, outcome));
    }
    out
}

/// A formula's source, whether it is a block, and its colour.
type Key = (SharedString, bool, [u8; 3]);

#[derive(Clone)]
enum Slot<T> {
    /// In the queue or being drawn.
    Pending,
    Ready(T),
    /// It cannot be drawn: it stays text.
    No,
    /// There was no room for it: it is text until it is tried again.
    NoRoom,
}

struct Entry<T> {
    slot: Slot<T>,
    bytes: usize,
    /// The sweep it was last asked for in.
    seen: u64,
    /// When it last found no room, and how often.
    tried: Option<Instant>,
    tries: u8,
}

/// What a frame gets when it asks for a formula.
enum Ask<T> {
    Ready(T),
    /// Text for now.
    Text,
    /// Text for now; put it in the queue.
    Draw,
    /// Text for now; it found no room once and is due again after `RETRY`.
    Wake,
}

/// The formulas' pictures, limited by their bytes. Room is made by a sweep: every window draws
/// once and so marks what it shows, and only what no window asked for is dropped. When what is
/// on show fills it, a new formula stays text and is tried again later.
struct Cache<T> {
    map: HashMap<Key, Entry<T>>,
    bytes: usize,
    /// The number of the last sweep.
    sweep: u64,
}

impl<T> Default for Cache<T> {
    fn default() -> Self {
        Cache {
            map: HashMap::new(),
            bytes: 0,
            sweep: 0,
        }
    }
}

impl<T: Clone> Cache<T> {
    /// A frame asks for the formula, which marks it as on show.
    fn ask(&mut self, key: &Key, now: Instant) -> Ask<T> {
        let sweep = self.sweep;
        let Some(e) = self.map.get_mut(key) else {
            let entry = Entry {
                slot: Slot::Pending,
                bytes: 0,
                seen: sweep,
                tried: None,
                tries: 0,
            };
            self.map.insert(key.clone(), entry);
            return Ask::Draw;
        };
        e.seen = sweep;
        match &e.slot {
            Slot::Ready(p) => Ask::Ready(p.clone()),
            Slot::Pending | Slot::No => Ask::Text,
            Slot::NoRoom if e.tried.is_none_or(|t| t + RETRY <= now) => {
                e.slot = Slot::Pending;
                Ask::Draw
            }
            Slot::NoRoom if e.tries <= 1 => Ask::Wake,
            Slot::NoRoom => Ask::Text,
        }
    }

    /// Whether the formula is still waited for: a sweep forgets what no window shows.
    fn pending(&self, key: &Key) -> bool {
        matches!(self.map.get(key), Some(e) if matches!(e.slot, Slot::Pending))
    }

    /// Bytes a chunk may fill: what is free, and after a sweep (`swept`) also what no window
    /// asked for in it.
    fn room(&self, swept: bool) -> usize {
        let unmarked = |e: &Entry<T>| {
            if swept && e.seen < self.sweep {
                e.bytes
            } else {
                0
            }
        };
        MAX_KEPT.saturating_sub(self.bytes) + self.map.values().map(unmarked).sum::<usize>()
    }

    /// Stores what became of a formula. Returns the pictures to free: those dropped to make
    /// room (only after a sweep, only what no window asked for in it, oldest first), or the
    /// new one if there is no room.
    fn finish(&mut self, key: Key, outcome: Outcome<T>, swept: bool, now: Instant) -> Vec<T> {
        let mut out = Vec::new();
        if !self.pending(&key) {
            if let Outcome::Drawn(p, _) = outcome {
                out.push(p);
            }
            return out;
        }
        let slot = match outcome {
            Outcome::Later => return out,
            Outcome::No => Slot::No,
            Outcome::Wait => Slot::NoRoom,
            Outcome::Drawn(p, bytes) => {
                if swept && self.bytes + bytes > MAX_KEPT {
                    let mut old: Vec<(u64, Key)> = self
                        .map
                        .iter()
                        .filter(|(_, e)| e.seen < self.sweep && e.bytes > 0)
                        .map(|(k, e)| (e.seen, k.clone()))
                        .collect();
                    old.sort();
                    for (_, k) in old {
                        if self.bytes + bytes <= MAX_KEPT {
                            break;
                        }
                        out.extend(self.remove(&k));
                    }
                }
                if self.bytes + bytes <= MAX_KEPT {
                    self.bytes += bytes;
                    if let Some(e) = self.map.get_mut(&key) {
                        e.bytes = bytes;
                    }
                    Slot::Ready(p)
                } else {
                    out.push(p);
                    Slot::NoRoom
                }
            }
        };
        if let Some(e) = self.map.get_mut(&key) {
            if matches!(slot, Slot::NoRoom) {
                e.tried = Some(now);
                e.tries = e.tries.saturating_add(1);
            }
            e.slot = slot;
        }
        out
    }

    fn remove(&mut self, key: &Key) -> Option<T> {
        let e = self.map.remove(key)?;
        self.bytes -= e.bytes;
        match e.slot {
            Slot::Ready(p) => Some(p),
            _ => None,
        }
    }

    /// After a sweep: forgets what no window asked for and has no picture, and the pictures too
    /// if there are too many entries. Returns the pictures to free.
    fn forget(&mut self) -> Vec<T> {
        let many = self.map.len() > MAX_ENTRIES;
        let gone: Vec<Key> = self
            .map
            .iter()
            .filter(|(_, e)| e.seen < self.sweep && (many || e.bytes == 0))
            .map(|(k, _)| k.clone())
            .collect();
        gone.iter().filter_map(|k| self.remove(k)).collect()
    }
}

/// The pictures, and the formulas waiting to be drawn.
#[derive(Default)]
struct Kept {
    cache: Cache<Picture>,
    queue: VecDeque<Key>,
    /// Whether a task is drawing the queue.
    drawing: bool,
    /// Whether a task waits to try the formulas again that found no room.
    waking: bool,
    /// In a sweep: a formula that wants room, and whom to tell when a window asks for it again.
    watch: Option<(Key, async_channel::Sender<()>)>,
    /// Time added to the clock, and the most bytes of pictures there were at once.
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
    if let Some((_, drew)) = kept.watch.take_if(|w| w.0 == key) {
        let _ = drew.try_send(());
    }
    match kept.cache.ask(&key, now) {
        Ask::Ready(p) => return Some(p),
        Ask::Text => {}
        Ask::Draw => {
            kept.queue.push_back(key);
            if !std::mem::replace(&mut kept.drawing, true) {
                draw_queue(cx);
            }
        }
        // Once, so it is tried again when nothing else draws the window. Not again after
        // that: a window with more formulas than fit would never be still.
        Ask::Wake => {
            if !std::mem::replace(&mut kept.waking, true) {
                cx.spawn(async move |cx| {
                    cx.background_executor().timer(RETRY).await;
                    cx.update(|cx| {
                        cx.global_mut::<Kept>().waking = false;
                        cx.refresh_windows();
                    });
                })
                .detach();
            }
        }
    }
    None
}

/// Draws what is queued, chunk after chunk, until nothing is left. Each chunk is stored before
/// the next is drawn, and none is rasterised without room for it, so the pictures in memory
/// never exceed `MAX_KEPT` and `FLIGHT`, however long the message.
fn draw_queue(cx: &mut App) {
    let svgs = cx.svg_renderer();
    cx.spawn(async move |cx| {
        // Whether the windows have marked what they show, in this run.
        let mut swept = false;
        loop {
            let (batch, room) = cx.update(|cx| {
                let kept = cx.global_mut::<Kept>();
                let mut batch = Vec::new();
                while batch.len() < CHUNK
                    && let Some(key) = kept.queue.pop_front()
                {
                    if kept.cache.pending(&key) {
                        batch.push(key);
                    }
                }
                kept.drawing = !batch.is_empty();
                (batch, kept.cache.room(swept))
            });
            if batch.is_empty() {
                return;
            }
            let svgs = svgs.clone();
            let done = cx
                .background_executor()
                .spawn(async move { draw_chunk(batch, room, &svgs) })
                .await;
            let sweep = cx.update(|cx| {
                let kept = cx.global_mut::<Kept>();
                let now = kept.now();
                #[cfg(test)]
                {
                    let flight = |d: &(Key, Outcome<Picture>)| match d.1 {
                        Outcome::Drawn(_, bytes) => bytes,
                        _ => 0,
                    };
                    let flight: usize = done.iter().map(flight).sum();
                    kept.peak = kept.peak.max(kept.cache.bytes + flight);
                }
                let (mut freed, mut back, mut wants) = (Vec::new(), Vec::new(), None);
                let stored = done.iter().any(|d| matches!(d.1, Outcome::Drawn(..)));
                // The first time without room: a frame has to see it, to wake up for it.
                let first = |d: &(Key, Outcome<Picture>)| {
                    matches!(d.1, Outcome::Wait)
                        && kept.cache.map.get(&d.0).is_some_and(|e| e.tries == 0)
                };
                let first = swept && done.iter().any(first);
                let mut sweep = !swept && kept.cache.map.len() > MAX_ENTRIES;
                for (key, outcome) in done {
                    match outcome {
                        Outcome::Later => back.push(key),
                        // Before it stays text, see what the windows no longer show.
                        Outcome::Wait if !swept => {
                            sweep = true;
                            wants.get_or_insert_with(|| key.clone());
                            back.push(key);
                        }
                        outcome => freed.extend(kept.cache.finish(key, outcome, swept, now)),
                    }
                }
                for key in back.into_iter().rev() {
                    kept.queue.push_front(key);
                }
                let sweep = sweep.then(|| {
                    kept.cache.sweep += 1;
                    let (drew, draws) = async_channel::bounded(2);
                    match wants {
                        Some(key) => kept.watch = Some((key, drew.clone())),
                        None => _ = drew.try_send(()),
                    }
                    (drew, draws)
                });
                for p in freed {
                    free(p.image, cx);
                }
                // Shows the new pictures; for a sweep, each window marks what it shows. Not
                // for any other chunk that drew nothing: the draw would ask for those due again,
                // and with very many formulas there is always one.
                if stored || first || sweep.is_some() {
                    cx.refresh_windows();
                }
                sweep
            });
            if let Some((late, draws)) = sweep {
                // A fixed time would not do: a window that draws slower would lose what it
                // shows, ask again, and start the next sweep.
                let timer = cx.background_executor().timer(LATE);
                cx.background_executor()
                    .spawn(async move {
                        timer.await;
                        let _ = late.try_send(());
                    })
                    .detach();
                let _ = draws.recv().await;
                cx.background_executor().timer(SWEEP).await;
                swept = true;
                cx.update(|cx| {
                    let kept = cx.global_mut::<Kept>();
                    kept.watch = None;
                    for p in kept.cache.forget() {
                        free(p.image, cx);
                    }
                });
            }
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
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use gpui_kit::component::text::markdown_ast::Node;
    use gpui_kit::{
        Context, IntoElement, Render, SharedString, TestAppContext, VisualTestContext, Window,
    };

    use super::{
        Ask, Cache, FLIGHT, Kept, Key, LATE, MAX_BITMAP, MAX_KEPT, MAX_SOURCE, Outcome, Picture,
        RETRY, Refused, SWEEP, claim, draw_chunk, formula, picture, valid,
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
        // A regular expression: `^` in the word before the opening dollar sign.
        ("^a$|^b$", &[]),
        ("s/^x$/^y$/", &[]),
        ("^[a-z]+$, ^[0-9]+$", &[]),
        ("^foo$ or ^bar$", &[]),
        // A path whose folder is a TeX command.
        ("$HOME\\to$x", &[]),
        ("$dir\\log$name", &[]),
        ("$root\\max$x", &[]),
        ("$x \\to$ and $a \\to b$", &["x \\to", "a \\to b"]),
        // Two dollar signs that are no formula.
        ("$$HOME/$$USER", &[]),
        ("pid $$ and $$", &[]),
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
            frame(cx, shown);
            cx.executor().advance_clock(SWEEP);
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
    fn a_window_that_draws_late_loses_nothing(cx: &mut TestAppContext) {
        let all = big(0, fit() + 5);
        frame(cx, &all);
        // Room is looked for, and the window takes its time to draw again.
        cx.run_until_parked();
        cx.executor().advance_clock(SWEEP * 5);
        let state = |cx: &mut TestAppContext| {
            cx.update(|cx| {
                let kept = cx.default_global::<Kept>();
                (kept.drawing, kept.cache.sweep, kept.cache.map.len())
            })
        };
        // Nothing was forgotten meanwhile, and no second sweep begun.
        assert_eq!(state(cx), (true, 1, all.len()));
        settle(cx, &all);
        assert_eq!(state(cx), (false, 1, all.len()));
        assert_eq!(frame(cx, &all), fit());
    }

    #[gpui_kit::test]
    fn a_window_that_no_longer_draws_is_not_waited_for(cx: &mut TestAppContext) {
        let all = big(0, fit() + 5);
        frame(cx, &all);
        // It is hidden: nothing asks again.
        cx.run_until_parked();
        cx.executor().advance_clock(LATE + SWEEP);
        cx.run_until_parked();
        let (drawing, waiting, kept) = cx.update(|cx| {
            let kept = cx.default_global::<Kept>();
            (kept.drawing, kept.queue.len(), kept.cache.bytes)
        });
        // What it waited for is forgotten; the pictures it has stay until room is needed.
        assert!(!drawing && waiting == 0);
        assert!(kept <= MAX_KEPT);
        assert_eq!(frame(cx, &all[..fit()]), fit());
    }

    /// A window that shows formulas. It counts its draws and the pictures in the last one, and
    /// each draw takes `slow`.
    struct Shown {
        texs: Rc<RefCell<Vec<SharedString>>>,
        draws: Rc<Cell<usize>>,
        pictures: Rc<Cell<usize>>,
        slow: Duration,
    }

    impl Render for Shown {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            cx.default_global::<Kept>().skew += self.slow;
            self.draws.set(self.draws.get() + 1);
            assert!(self.draws.get() < 1500, "the window is drawn without end");
            let has = |tex: &&SharedString| picture(tex, false, gpui_kit::black(), cx).is_some();
            let pictures = self.texs.borrow().iter().filter(has).count();
            self.pictures.set(pictures);
            gpui_kit::div()
        }
    }

    fn window(
        cx: &mut TestAppContext,
        texs: Vec<SharedString>,
        slow: Duration,
    ) -> (Shown, &mut VisualTestContext) {
        let shown = Shown {
            texs: Rc::new(RefCell::new(texs)),
            draws: Rc::default(),
            pictures: Rc::default(),
            slow,
        };
        let view = Shown {
            texs: shown.texs.clone(),
            draws: shown.draws.clone(),
            pictures: shown.pictures.clone(),
            slow,
        };
        let (_, cx) = cx.add_window_view(|_, _| view);
        (shown, cx)
    }

    /// Time passes until nothing is drawn any more, and (`woken`) nothing waits to be tried
    /// again. Nobody draws the window but the program.
    fn rest(cx: &mut TestAppContext, woken: bool) {
        for _ in 0..400 {
            cx.run_until_parked();
            let busy = cx.update(|cx| {
                let kept = cx.default_global::<Kept>();
                kept.drawing || (woken && kept.waking)
            });
            if !busy {
                return;
            }
            later(cx, SWEEP);
        }
        panic!("it does not come to rest");
    }

    #[gpui_kit::test]
    fn a_picture_appears_by_itself(cx: &mut TestAppContext) {
        let (first, second) = (big(0, fit()), big(500, 2));
        let (shown, cx) = window(cx, [first.clone(), second.clone()].concat(), Duration::ZERO);
        rest(cx, false);
        // What fits is on show, though nothing but the pictures being ready drew the window.
        assert_eq!(shown.pictures.get(), first.len());
        // The first are gone from it, as after scrolling, and nothing draws it. The second,
        // which found no room, are tried again by themselves.
        *shown.texs.borrow_mut() = second.clone();
        rest(cx, true);
        assert_eq!(shown.pictures.get(), second.len());
    }

    #[gpui_kit::test]
    fn very_many_formulas_come_to_rest(cx: &mut TestAppContext) {
        // 76 KB of message, in a window that takes its time to draw. One pass over those
        // without room took longer than `RETRY`, so the first were due again.
        let (shown, cx) = window(cx, big(0, 3000), Duration::from_millis(100));
        rest(cx, true);
        assert_eq!(shown.pictures.get(), fit());
        let draws = shown.draws.get();
        later(cx, RETRY * 5);
        cx.run_until_parked();
        assert_eq!(shown.draws.get(), draws, "drawn again at rest");
    }

    fn chunk_key(tex: &str) -> Key {
        (SharedString::from(tex.to_owned()), true, [0, 0, 0])
    }

    #[gpui_kit::test]
    fn the_bitmap_is_as_big_as_promised(cx: &mut TestAppContext) {
        let svgs = cx.update(|cx| cx.svg_renderer());
        for tex in [r"\frac{-b \pm \sqrt{b^2-4ac}}{2a}", r"\rule{30em}{12em}"] {
            let f = formula(tex, true, [0, 0, 0]).expect("laid out");
            let mut done = draw_chunk(vec![chunk_key(tex)], MAX_KEPT, &svgs);
            let Some((_, Outcome::Drawn(p, bytes))) = done.pop() else {
                panic!("{tex}: not drawn");
            };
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
        let done = draw_chunk(vec![chunk_key(r"\rule{400em}{400em}")], MAX_KEPT, &svgs);
        assert!(matches!(done[0].1, Outcome::No));
    }

    #[gpui_kit::test]
    fn a_chunk_draws_what_there_is_room_for(cx: &mut TestAppContext) {
        let svgs = cx.update(|cx| cx.svg_renderer());
        let keys = |n| -> Vec<Key> {
            big(0, n)
                .into_iter()
                .map(|tex| (tex, false, [0, 0, 0]))
                .collect()
        };
        let each = formula(&big(0, 1)[0], false, [0, 0, 0]).unwrap().bytes();
        // No room: nothing is rasterised.
        let done = draw_chunk(keys(3), each - 1, &svgs);
        assert!(done.iter().all(|d| matches!(d.1, Outcome::Wait)));
        // Room for two.
        let done = draw_chunk(keys(3), 2 * each + each / 2, &svgs);
        let drawn = |d: &&(Key, Outcome<Picture>)| matches!(d.1, Outcome::Drawn(..));
        assert_eq!(done.iter().filter(drawn).count(), 2);
        assert!(matches!(done[2].1, Outcome::Wait));
        // Room for all, but a chunk holds no more than `FLIGHT`: the rest comes later.
        let done = draw_chunk(keys(12), MAX_KEPT, &svgs);
        let n = done.iter().filter(drawn).count();
        assert!(n >= 1 && n * each <= FLIGHT, "{n} drawn");
        assert!(done[n..].iter().all(|d| matches!(d.1, Outcome::Later)));
    }

    fn key(n: usize) -> Key {
        (SharedString::from(format!("x_{{{n}}}")), false, [0, 0, 0])
    }

    /// A window asks for formula `n`; if it is to be drawn, that is done at once, with `bytes`
    /// of picture. Returns the pictures freed.
    fn show(cache: &mut Cache<usize>, n: usize, bytes: usize, swept: bool) -> Vec<usize> {
        let now = Instant::now();
        match cache.ask(&key(n), now) {
            Ask::Draw => cache.finish(key(n), Outcome::Drawn(n, bytes), swept, now),
            _ => Vec::new(),
        }
    }

    #[test]
    fn what_the_windows_show_is_never_dropped() {
        let each = MAX_KEPT / 300;
        let mut cache = Cache::default();
        for n in 0..300 {
            assert!(show(&mut cache, n, each, false).is_empty());
        }
        // It is full. A sweep: the windows draw, those 300 formulas and 100 more.
        cache.sweep += 1;
        let freed: Vec<usize> = (0..400)
            .flat_map(|n| show(&mut cache, n, each, true))
            .collect();
        // The new ones find no room; none on show was dropped for them.
        assert_eq!(freed, (300..400).collect::<Vec<_>>());
        assert!(cache.bytes <= MAX_KEPT);
        let now = Instant::now();
        assert!(matches!(cache.ask(&key(0), now), Ask::Ready(0)));
        // It is tried again later, not on the next frame; and woken for only once.
        assert!(matches!(cache.ask(&key(399), now), Ask::Wake));
        assert!(matches!(cache.ask(&key(399), now + RETRY), Ask::Draw));
        cache.finish(key(399), Outcome::Wait, true, now + RETRY);
        assert!(matches!(cache.ask(&key(399), now + RETRY), Ask::Text));
        assert!(matches!(cache.ask(&key(399), now + RETRY * 2), Ask::Draw));
        // What cannot be drawn is not tried again.
        cache.finish(key(399), Outcome::No, true, now);
        assert!(matches!(cache.ask(&key(399), now + RETRY * 9), Ask::Text));
    }

    #[test]
    fn what_no_window_shows_makes_room() {
        let each = MAX_KEPT / 300;
        let mut cache = Cache::default();
        for n in 0..300 {
            show(&mut cache, n, each, false);
        }
        // Before a sweep nothing is dropped: nobody knows what is on show.
        assert_eq!(show(&mut cache, 300, each, false), [300]);
        assert!(cache.room(false) < each);
        // A sweep: the windows draw, and only the first 100 are still on show.
        cache.sweep += 1;
        for n in 0..100 {
            show(&mut cache, n, each, true);
        }
        assert!(cache.room(true) >= 200 * each);
        let freed: Vec<usize> = (301..311)
            .flat_map(|n| show(&mut cache, n, each, true))
            .collect();
        // Only as many as needed, and none that is on show.
        assert_eq!(freed.len(), 10, "{freed:?}");
        assert!(freed.iter().all(|n| (100..300).contains(n)), "{freed:?}");
        assert!(cache.bytes <= MAX_KEPT);
        let now = Instant::now();
        assert!(matches!(cache.ask(&key(310), now), Ask::Ready(310)));
        // What has no picture and is not on show is forgotten in the next sweep.
        cache.sweep += 1;
        cache.ask(&key(0), now);
        assert!(cache.forget().is_empty());
        assert!(!cache.map.contains_key(&key(300)) && cache.map.contains_key(&key(0)));
        assert!(
            cache.map.contains_key(&key(150)),
            "a picture stays until room is needed"
        );
        // One that was forgotten while it was drawn is not kept.
        let mut cache: Cache<usize> = Cache::default();
        assert_eq!(
            cache.finish(key(1), Outcome::Drawn(1, each), false, now),
            [1]
        );
        assert_eq!(cache.bytes, 0);
    }
}
