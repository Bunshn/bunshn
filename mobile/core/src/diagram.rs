//! Mermaid sources to PNG, in the app's colours: the same pure-Rust renderer as the desktop's
//! makes an SVG, `resvg` rasterises it. Slow enough to run off the UI thread.

use std::sync::{Arc, OnceLock};

use resvg::{tiny_skia, usvg};

use crate::model::DiagramKind;

// Catppuccin Mocha, as in `app.rs`.
const BASE: &str = "#1e1e2e";
const SURFACE: &str = "#313244";
const SURFACE1: &str = "#45475a";
const TEXT: &str = "#cdd6f4";
const SUBTEXT: &str = "#a6adc8";

/// Bitmap width: a phone screen's worth of pixels, so the image is sharp at full width.
const WIDTH: f32 = 1080.;
/// Tallest bitmap (a 1080 x 4096 RGBA image is 17 MB).
const MAX_HEIGHT: f32 = 4096.;

pub fn render(kind: DiagramKind, src: &str) -> Result<Vec<u8>, String> {
    let src = src.to_owned();
    // The renderer is young; a panic on odd input must not take the app down.
    std::panic::catch_unwind(move || png(&svg(kind, &src)?))
        .unwrap_or_else(|_| Err("the renderer crashed on this diagram".into()))
}

fn svg(kind: DiagramKind, src: &str) -> Result<String, String> {
    match kind {
        DiagramKind::Mermaid => {
            let mut t = mermaid_rs_renderer::Theme::dark();
            let s = str::to_owned;
            t.font_family = "sans-serif".into();
            t.background = s(BASE);
            t.primary_color = s(SURFACE);
            t.primary_text_color = s(TEXT);
            t.primary_border_color = s(SURFACE1);
            t.line_color = s(SUBTEXT);
            t.secondary_color = s(SURFACE1);
            t.tertiary_color = s(SURFACE);
            t.edge_label_background = s(BASE);
            t.cluster_background = s(BASE);
            t.cluster_border = s(SURFACE1);
            t.text_color = s(TEXT);
            let opts = mermaid_rs_renderer::RenderOptions {
                theme: t,
                ..Default::default()
            };
            mermaid_rs_renderer::render_with_options(src, opts).map_err(|e| e.to_string())
        }
        DiagramKind::Svg => Ok(src.to_owned()),
    }
}

/// The system's fonts, read once (the SVGs name `sans-serif`).
fn fonts() -> Arc<usvg::fontdb::Database> {
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let mut db = usvg::fontdb::Database::new();
            db.load_system_fonts();
            #[cfg(target_os = "android")]
            {
                db.load_fonts_dir("/system/fonts");
                db.set_sans_serif_family("Roboto");
            }
            Arc::new(db)
        })
        .clone()
}

fn png(svg: &str) -> Result<Vec<u8>, String> {
    let opt = usvg::Options {
        fontdb: fonts(),
        ..Default::default()
    };
    let tree = usvg::Tree::from_str(svg, &opt).map_err(|e| e.to_string())?;
    let size = tree.size();
    let scale = (WIDTH / size.width())
        .min(MAX_HEIGHT / size.height())
        .min(3.);
    let (w, h) = (
        (size.width() * scale).ceil() as u32,
        (size.height() * scale).ceil() as u32,
    );
    let mut pixmap = tiny_skia::Pixmap::new(w, h).ok_or("the diagram is empty")?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    pixmap.encode_png().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_kinds_become_pngs() {
        const PNG: &[u8] = b"\x89PNG";
        let m = render(DiagramKind::Mermaid, "graph TD\n A[Phone] --> B[Server]\n").unwrap();
        assert!(m.starts_with(PNG));
        let svg = "<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'/>";
        assert!(render(DiagramKind::Svg, svg).unwrap().starts_with(PNG));
    }
}
