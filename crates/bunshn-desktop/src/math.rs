//! Math in Markdown: `$…$` in a line and `$$…$$` as a block, drawn as pictures.
//!
//! RaTeX (pure Rust, KaTeX's syntax and fonts) lays the formula out and writes an SVG with the
//! glyphs as outlines; GPUI rasterises it like a diagram. What is no valid formula stays text, as
//! do prices ("$5 and $10").

use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::component::text::{
    InlineElement, InlineRenderContext, MarkdownNode, MarkdownParseContext, MarkdownPlugin,
    markdown_ast,
};
use gpui_kit::*;
use ratex_layout::{LayoutOptions, layout, to_display_list};
use ratex_svg::{SvgOptions, render_to_svg};
use ratex_types::color::Color;
use ratex_types::math_style::MathStyle;

use crate::linked_image::free;

/// Longest formula drawn, in bytes: the text is an agent's.
const MAX_SOURCE: usize = 4000;
/// Formulas kept as pictures. A long chat with more draws them again as they scroll in.
const MAX_KEPT: usize = 300;
/// SVG units per em. GPUI rasterises at twice that, enough for chat text on a 2x screen.
const EM: f64 = 20.;
/// Room around the formula in SVG units, for strokes and slanted glyphs.
const PAD: f64 = 1.;

/// A formula as SVG, with its size in em of the text around it.
#[derive(Debug)]
pub(crate) struct Formula {
    pub svg: String,
    pub w: f32,
    pub h: f32,
    /// From the top edge down to the baseline.
    pub baseline: f32,
}

/// Whether `$value$` in a line is math and not two prices: as pandoc reads it, the formula
/// touches both dollar signs and no digit follows the closing one.
fn reads_as_math(value: &str, after: &str) -> bool {
    let edge = |c: Option<char>| c.is_some_and(|c| !c.is_whitespace());
    edge(value.chars().next())
        && edge(value.chars().next_back())
        && !after.starts_with(|c: char| c.is_ascii_digit())
}

/// Whether RaTeX can read `tex`.
fn valid(tex: &str) -> bool {
    tex.len() <= MAX_SOURCE
        && crate::diagram::caught(|| ratex_parser::parse(tex).is_ok()).unwrap_or(false)
}

/// Draws `tex` in `colour` (r, g, b), as a block (`display`) or as part of a line.
pub(crate) fn formula(tex: &str, display: bool, colour: [u8; 3]) -> Option<Formula> {
    if tex.len() > MAX_SOURCE {
        return None;
    }
    crate::diagram::caught(|| {
        let nodes = ratex_parser::parse(tex).ok()?;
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
            return None;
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
        let em = |v: f64| ((v * EM + PAD) / EM) as f32;
        Some(Formula {
            svg,
            w: em(w) + (PAD / EM) as f32,
            h: em(h) + (PAD / EM) as f32,
            baseline: em(list.height),
        })
    })
    .flatten()
}

#[derive(Clone)]
struct Picture {
    image: Arc<RenderImage>,
    w: f32,
    h: f32,
    baseline: f32,
}

/// The drawn formulas, by source, kind and colour. `None`: it could not be drawn.
#[derive(Default)]
struct Kept(HashMap<(SharedString, bool, [u8; 3]), Option<Picture>>);

impl Global for Kept {}

fn picture(tex: &SharedString, display: bool, colour: Hsla, cx: &mut App) -> Option<Picture> {
    let c = Rgba::from(colour);
    let colour = [c.r, c.g, c.b].map(|v| (v.clamp(0., 1.) * 255.).round() as u8);
    let key = (tex.clone(), display, colour);
    if let Some(kept) = cx.default_global::<Kept>().0.get(&key) {
        return kept.clone();
    }
    let svgs = cx.svg_renderer();
    let drawn = formula(tex, display, colour).and_then(|f| {
        let image = svgs.render_single_frame(f.svg.as_bytes(), 1.).ok()?;
        Some(Picture {
            image,
            w: f.w,
            h: f.h,
            baseline: f.baseline,
        })
    });
    if cx.global::<Kept>().0.len() >= MAX_KEPT {
        let old = std::mem::take(&mut cx.global_mut::<Kept>().0);
        for p in old.into_values().flatten() {
            free(p.image, cx);
        }
    }
    cx.global_mut::<Kept>().0.insert(key, drawn.clone());
    drawn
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
        let tex = match node {
            markdown_ast::Node::Math(m) if self.block => m.value.trim(),
            markdown_ast::Node::InlineMath(m) if !self.block => {
                let end = node.position()?.end.offset;
                let after = cx.source().get(end..).unwrap_or_default();
                reads_as_math(&m.value, after).then_some(m.value.as_str())?
            }
            _ => return None,
        };
        if !valid(tex) {
            return None;
        }
        Some(
            MarkdownNode::new(self.name().to_owned(), SharedString::from(tex.to_owned()))
                .text(tex.to_owned())
                .markdown(cx.node_source(node).unwrap_or_default().to_owned()),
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
    use super::{MAX_SOURCE, formula, reads_as_math, valid};

    #[test]
    fn prices_are_not_math() {
        // "$5 and $10": the formula would be "5 and ".
        assert!(!reads_as_math("5 and ", "10"));
        assert!(!reads_as_math(" x ", ""));
        assert!(!reads_as_math("", ""));
        // "$5$10" is no formula either.
        assert!(!reads_as_math("5", "10"));
        assert!(reads_as_math("x^2", " and"));
        assert!(reads_as_math("E = mc^2", "."));
    }

    #[test]
    fn a_formula_becomes_a_picture_with_its_baseline() {
        let f = formula(r"\frac{a}{b}", false, [10, 20, 30]).expect("drawn");
        assert!(
            f.svg.starts_with("<svg"),
            "{}",
            &f.svg[..40.min(f.svg.len())]
        );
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
    fn what_is_no_formula_stays_text() {
        assert!(valid(r"\int_0^1 x^2\,dx = \frac{1}{3}"));
        assert!(!valid(r"\frac{a}{"));
        assert!(!valid(r"\notacommand{x}"));
        assert!(!valid(&"x".repeat(MAX_SOURCE + 1)));
        assert!(formula(r"\frac{a}{", false, [0, 0, 0]).is_none());
        assert!(formula("", false, [0, 0, 0]).is_none());
    }
}
