//! Mermaid sources to PNG, in the app's colours: the same pure-Rust renderer as the desktop's
//! makes an SVG, `resvg` rasterises it. Slow enough to run off the UI thread.

use std::sync::{Arc, OnceLock};

use resvg::{tiny_skia, usvg};

use crate::model::DiagramKind;

/// The app's theme, which a diagram is drawn in: see `crate::brand_palette`.
#[derive(Clone, Default, PartialEq)]
pub struct Look {
    pub palette: String,
    pub dark: bool,
}

/// Bitmap width: a phone screen's worth of pixels, so the image is sharp at full width.
const WIDTH: f32 = 1080.;
/// Tallest bitmap (a 1080 x 4096 RGBA image is 17 MB).
const MAX_HEIGHT: f32 = 4096.;

pub fn render(kind: DiagramKind, src: &str, look: &Look) -> Result<Vec<u8>, String> {
    let (src, look) = (src.to_owned(), look.clone());
    // The renderer is young; a panic on odd input must not take the app down.
    std::panic::catch_unwind(move || png(&svg(kind, &src, &look)?))
        .unwrap_or_else(|_| Err("the renderer crashed on this diagram".into()))
}

fn svg(kind: DiagramKind, src: &str, look: &Look) -> Result<String, String> {
    match kind {
        DiagramKind::Mermaid => {
            let roles = crate::brand_palette(look.palette.clone(), look.dark);
            let c = |role: &str| format!("#{:06x}", roles[role]);
            // The desktop's choice of roles (`bunshn-desktop` `diagram.rs`).
            let mut t = if look.dark {
                mermaid_rs_renderer::Theme::dark()
            } else {
                mermaid_rs_renderer::Theme::modern()
            };
            // Light palettes put the message surface too close to the code background.
            let node = c(if look.dark {
                "message-surface"
            } else {
                "background"
            });
            t.font_family = "sans-serif".into();
            t.background = c("code-bg");
            t.primary_color = node.clone();
            t.primary_text_color = c("foreground");
            t.primary_border_color = c("border");
            t.line_color = c("muted-fg");
            t.secondary_color = c("muted");
            t.tertiary_color = node.clone();
            t.edge_label_background = c("code-bg");
            t.cluster_background = c("code-bg");
            t.cluster_border = c("border");
            t.text_color = c("foreground");
            t.sequence_actor_fill = node;
            t.sequence_actor_border = c("border");
            t.sequence_actor_line = c("muted-fg");
            t.sequence_note_fill = c("muted");
            t.sequence_note_border = c("border");
            t.sequence_activation_fill = c("muted");
            t.sequence_activation_border = c("muted-fg");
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
        // Anybody can have written it: it may show no file and reach no other computer.
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_string: Box::new(|_, _| None),
            ..Default::default()
        },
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
        let graph = "graph TD\n A[Phone] --> B[Server]\n";
        let [dark, light] = [true, false].map(|dark| {
            let look = Look {
                dark,
                ..Default::default()
            };
            render(DiagramKind::Mermaid, graph, &look).unwrap()
        });
        assert!(dark.starts_with(PNG));
        assert_ne!(dark, light);
        let svg = "<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'/>";
        let drawn = render(DiagramKind::Svg, svg, &Look::default()).unwrap();
        assert!(drawn.starts_with(PNG));
    }

    #[test]
    fn a_drawing_shows_no_files() {
        let mut red = tiny_skia::Pixmap::new(9, 9).unwrap();
        red.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
        let file = std::env::temp_dir().join(format!("bunshn-red-{}.png", std::process::id()));
        std::fs::write(&file, red.encode_png().unwrap()).unwrap();
        let svg = |body: &str| {
            format!("<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'>{body}</svg>")
        };
        let draw = |body: &str| render(DiagramKind::Svg, &svg(body), &Look::default()).unwrap();
        // A drawing in a drawing.
        let with = |body: &str| {
            let data = svg(body).replace('<', "&lt;");
            format!("<image width='9' height='9' href=\"data:image/svg+xml;utf8,{data}\"/>")
        };
        let path = file.display();
        let image = format!("<image href='{path}' width='9' height='9'/>");
        let filter = format!(
            "<filter id='f'><feImage href='{path}'/></filter>\
             <rect width='9' height='9' filter='url(#f)'/>"
        );
        let drawn = [&image, &filter, &with(&image)].map(|body| draw(body));
        std::fs::remove_file(&file).unwrap();
        assert_eq!(drawn, [draw(""), draw(""), draw("")]);
        // A picture it brings along is shown.
        let own = with("<rect width='9' height='9'/>");
        assert_ne!(draw(&own), draw(""));
    }
}
