//! Show standalone image links as a grid in finished chat messages.

use std::{
    borrow::Cow,
    cell::{Ref, RefCell},
    collections::HashMap,
    ops::Range,
    path::Path,
    rc::Rc,
};

use gpui_kit::component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use markdown::{ParseOptions, mdast::Node, to_mdast};

use crate::{
    BunshnApp,
    linked_image::{self, Cache, Source, State, contained_image, image_actions},
    sidebar::icon,
    theme::{self, Palette},
};

const TILE_HEIGHT: f32 = 164.;

struct Block {
    range: Range<usize>,
    links: Vec<Link>,
}

struct Link {
    url: String,
    label: String,
}

/// Find paragraphs and lists made up entirely of links. Leave links inside prose alone.
fn blocks(text: &str) -> Vec<Block> {
    if !text.contains('[') && !text.contains("http") {
        return Vec::new();
    }
    let Ok(Node::Root(root)) = to_mdast(text, &ParseOptions::gfm()) else {
        return Vec::new();
    };
    let mut definitions = HashMap::new();
    for node in &root.children {
        if let Node::Definition(definition) = node {
            definitions
                .entry(definition.identifier.as_str())
                .or_insert(definition.url.as_str());
        }
    }
    root.children
        .iter()
        .filter_map(|node| {
            let position = node.position()?;
            let links = match node {
                Node::Paragraph(paragraph) => paragraph_links(&paragraph.children, &definitions)?,
                Node::List(list) => {
                    let mut links = Vec::new();
                    for item in &list.children {
                        let Node::ListItem(item) = item else {
                            return None;
                        };
                        let [Node::Paragraph(paragraph)] = &item.children[..] else {
                            return None;
                        };
                        links.extend(paragraph_links(&paragraph.children, &definitions)?);
                    }
                    links
                }
                _ => return None,
            };
            Some(Block {
                range: position.start.offset..position.end.offset,
                links,
            })
        })
        .collect()
}

fn paragraph_links(nodes: &[Node], definitions: &HashMap<&str, &str>) -> Option<Vec<Link>> {
    let mut links = Vec::new();
    for node in nodes {
        let (url, label) = match node {
            Node::Link(link) => (link.url.as_str(), node.to_string()),
            Node::LinkReference(link) => (
                *definitions.get(link.identifier.as_str())?,
                node.to_string(),
            ),
            Node::Image(image) => (image.url.as_str(), image.alt.clone()),
            Node::ImageReference(image) => (
                *definitions.get(image.identifier.as_str())?,
                image.alt.clone(),
            ),
            Node::Text(text)
                if text
                    .value
                    .chars()
                    .all(|c| c.is_whitespace() || matches!(c, '·' | '•' | '|' | ',')) =>
            {
                continue;
            }
            Node::Break(_) => continue,
            _ => return None,
        };
        links.push(Link {
            url: url.to_owned(),
            label,
        });
    }
    (!links.is_empty()).then_some(links)
}

fn has_pictures(text: &str) -> bool {
    text.contains("![") || text.contains("<img")
}

/// Make each picture in prose a link to itself, so a click opens it. One that is not `drawn` gets
/// a label in its place, or only its words where a link already holds it.
pub(crate) fn label_pictures<'a>(text: &'a str, drawn: impl Fn(&str) -> bool) -> Cow<'a, str> {
    if !has_pictures(text) {
        return text.into();
    }
    let Ok(document) = to_mdast(text, &ParseOptions::gfm()) else {
        return text.into();
    };
    let mut pending = vec![(&document, false)];
    let mut definitions = HashMap::new();
    let mut images = Vec::new();
    let mut edits = Vec::new();
    while let Some((node, linked)) = pending.pop() {
        match node {
            Node::Definition(definition) => {
                definitions
                    .entry(definition.identifier.as_str())
                    .or_insert(definition.url.as_str());
            }
            Node::Image(_) | Node::ImageReference(_) => images.push((node, linked)),
            Node::Html(html) => {
                let range = html.position.as_ref().map(|p| p.start.offset..p.end.offset);
                edits.extend(
                    range
                        .into_iter()
                        .flat_map(|r| label_tags(text, r, linked, &drawn)),
                );
            }
            node => {
                let linked = linked || matches!(node, Node::Link(_) | Node::LinkReference(_));
                let children = node.children().into_iter().flatten().rev();
                pending.extend(children.map(|child| (child, linked)));
            }
        }
    }
    for (node, linked) in images {
        let (url, alt) = match node {
            Node::Image(image) => (image.url.as_str(), image.alt.as_str()),
            Node::ImageReference(image) => {
                let Some(url) = definitions.get(image.identifier.as_str()) else {
                    continue;
                };
                (*url, image.alt.as_str())
            }
            _ => continue,
        };
        let Some(position) = node.position() else {
            continue;
        };
        let start = position.start.offset;
        if drawn(url) {
            if !linked {
                let whole = start..position.end.offset;
                let link = format!("[{}](<{}>)", &text[whole.clone()], in_link(url));
                edits.push((whole, link));
            }
            continue;
        }
        if linked {
            let words = if alt.is_empty() { "Image" } else { alt };
            let words = words.replace(['[', ']'], "");
            edits.push((start..position.end.offset, words));
        } else if text.get(start..start + 2) == Some("![") {
            let label = if alt.is_empty() { "[Load image" } else { "[" };
            edits.push((start..start + 2, label.to_owned()));
        }
    }
    edits.sort_by_key(|(range, _)| range.start);
    let mut labelled = Cow::Borrowed(text);
    for (range, label) in edits.into_iter().rev() {
        labelled.to_mut().replace_range(range, &label);
    }
    labelled
}

/// `url` as it can stand between `<` and `>`, also in a table.
fn in_link(url: &str) -> String {
    let mut out = String::new();
    for c in url.chars() {
        match c {
            '\\' | '<' | '>' | '&' | '|' => out.push_str(&format!("%{:02X}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// The same for `<img>` tags in the raw HTML at `html`: what to put in place of each.
fn label_tags(
    text: &str,
    html: Range<usize>,
    linked: bool,
    drawn: impl Fn(&str) -> bool,
) -> Vec<(Range<usize>, String)> {
    let mut edits = Vec::new();
    let mut at = html.start;
    while let Some(start) = text[at..html.end].find("<img").map(|i| at + i) {
        let end = text[start..html.end]
            .find('>')
            .map_or(html.end, |i| start + i + 1);
        at = end;
        let tag = &text[start..end];
        let value = |name: &str| {
            let (_, rest) = tag.split_once(name)?;
            let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            rest[1..].split(quote).next()
        };
        let Some(url) = value(" src=") else {
            continue;
        };
        let words = value(" alt=").filter(|alt| !alt.is_empty());
        // Inside a link when the last one that started before it has not ended.
        let linked = linked || text[..start].rfind("<a ") > text[..start].rfind("</a>");
        let words = match (drawn(url), linked) {
            (true, true) => continue,
            (true, false) => tag,
            (false, true) => {
                edits.push((start..end, words.unwrap_or("Image").to_owned()));
                continue;
            }
            (false, false) => words.unwrap_or("Load image"),
        };
        let label = format!("<a href=\"{}\">{words}</a>", url.replace('"', "%22"));
        edits.push((start..end, label));
    }
    edits
}

/// Prepare the same Markdown segments that rich-text rendering gives to TextView.
fn prepare_markdown<'a>(text: &'a str, root: Option<&Path>) -> Cow<'a, str> {
    let mut markdown = Cow::Borrowed(text);
    if has_pictures(text) {
        for segment in crate::diagram::split(text).into_iter().rev() {
            if let crate::diagram::Segment::Text(part) = segment
                && let Cow::Owned(links) =
                    label_pictures(part, |url| linked_image::drawn(url, root))
            {
                let range = text
                    .substr_range(part)
                    .expect("text segment is a substring");
                markdown.to_mut().replace_range(range, &links);
            }
        }
    }
    markdown
}

/// Kept with each finished message so scrolling and streaming deltas reuse the parsed content.
#[derive(Default)]
pub(crate) struct MessageCache(RefCell<Option<PreparedMessage>>);

impl MessageCache {
    pub(crate) fn prepare(
        &self,
        text: &str,
        workspace: Option<&Rc<Path>>,
        gallery: bool,
    ) -> Ref<'_, PreparedMessage> {
        let needs_prepare = self
            .0
            .borrow()
            .as_ref()
            .is_none_or(|message| message.workspace.as_ref() != workspace);
        if needs_prepare {
            self.0.replace(Some(PreparedMessage::new(
                text,
                workspace.cloned(),
                gallery,
            )));
        }
        Ref::map(self.0.borrow(), |entry| entry.as_ref().unwrap())
    }
}

pub(crate) struct PreparedMessage {
    workspace: Option<Rc<Path>>,
    markdown: Option<String>,
    tiles: Vec<Tile>,
}

impl PreparedMessage {
    fn new(text: &str, workspace: Option<Rc<Path>>, gallery: bool) -> Self {
        let root = workspace.as_deref();
        let mut body = String::new();
        let mut tiles = Vec::new();
        let mut offset = 0;
        if gallery {
            for block in blocks(text) {
                let Some(block_tiles) = block
                    .links
                    .into_iter()
                    .map(|link| {
                        Source::from_link(&link.url, root).map(|source| Tile {
                            source,
                            label: link.label,
                        })
                    })
                    .collect::<Option<Vec<_>>>()
                else {
                    continue;
                };
                body.push_str(&text[offset..block.range.start]);
                tiles.extend(block_tiles);
                offset = block.range.end;
            }
        }
        let body = if tiles.is_empty() {
            Cow::Borrowed(text)
        } else {
            body.push_str(&text[offset..]);
            Cow::Owned(body)
        };
        let markdown = match prepare_markdown(&body, root) {
            Cow::Owned(markdown) => Some(markdown),
            Cow::Borrowed(_) => match body {
                Cow::Owned(body) => Some(body),
                Cow::Borrowed(_) => None,
            },
        };
        Self {
            workspace,
            markdown,
            tiles,
        }
    }

    pub(crate) fn markdown<'a>(&'a self, text: &'a str) -> &'a str {
        self.markdown.as_deref().unwrap_or(text)
    }
}

/// Collect the images inside the timeline's scroll area during layout (clones share one list).
#[derive(Clone, Default)]
pub(crate) struct Visibility(Rc<RefCell<Vec<Source>>>);

impl Visibility {
    fn tile(&self, source: Source) -> impl IntoElement {
        let visible = self.0.clone();
        canvas(
            move |bounds, window, _| {
                if bounds.intersects(&window.content_mask().bounds) {
                    visible.borrow_mut().push(source);
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }

    pub(crate) fn finish(self, cache: Entity<Cache>) -> impl IntoElement {
        canvas(
            move |_, window, cx| {
                window.defer(cx, move |_, cx| {
                    linked_image::show_gallery(
                        &cache,
                        std::mem::take(&mut *self.0.borrow_mut()),
                        cx,
                    );
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_0()
    }
}

#[derive(Clone)]
struct Tile {
    source: Source,
    label: String,
}

impl BunshnApp {
    pub(crate) fn gallery_message(
        &self,
        id: String,
        text: &str,
        message: &PreparedMessage,
        visibility: &Visibility,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let body = message.markdown(text);
        if message.tiles.is_empty() {
            return self.rich_text(id, body, self.selected.as_ref(), pal, cx);
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .when(!body.trim().is_empty(), |d| {
                d.child(self.rich_text(id.clone(), body, self.selected.as_ref(), pal, cx))
            })
            .child(self.image_grid(format!("{id}-images"), &message.tiles, visibility, pal, cx))
            .into_any_element()
    }

    fn image_grid(
        &self,
        id: String,
        tiles: &[Tile],
        visibility: &Visibility,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let columns = if self.chat_w >= 560. {
            3
        } else if self.chat_w >= 350. {
            2
        } else {
            1
        };
        div()
            .id(SharedString::from(id))
            .grid()
            .grid_cols(tiles.len().min(columns) as u16)
            .gap(px(8.))
            .when(tiles.len() == 1, |grid| grid.max_w(px(420.)))
            .children(
                tiles
                    .iter()
                    .cloned()
                    .enumerate()
                    .map(|(index, tile)| self.image_tile(index, tile, visibility, pal, cx)),
            )
            .into_any_element()
    }

    fn image_tile(
        &self,
        index: usize,
        tile: Tile,
        visibility: &Visibility,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let expand_source = tile.source.clone();
        let expand = Button::new("expand-preview-image")
            .small()
            .ghost()
            .icon(icon("maximize-2"))
            .tooltip("Maximise")
            .on_click(cx.listener(move |app, _, window, cx| {
                app.open_picture(expand_source.clone(), window, cx);
            }));
        let mut actions = div()
            .absolute()
            .top(px(6.))
            .right(px(6.))
            .flex()
            .items_center()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(6.))
            .border_1()
            .border_color(pal.border)
            .bg(pal.popover)
            // A press on a button is not one on the picture.
            .occlude()
            .child(expand);
        let state = self.linked_images.read(cx).state(&tile.source);
        let show_actions = state.is_some() || !tile.source.requires_click();
        let body = match state {
            Some(State::Ready { image, .. }) => {
                actions = actions.children(image_actions(image, cx));
                let source = tile.source.clone();
                div()
                    .id("picture")
                    .debug_selector(|| "tile".into())
                    .w_full()
                    .h(px(TILE_HEIGHT - 2.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.open_picture(source.clone(), window, cx);
                    }))
                    .child(contained_image(image.rendered.clone()))
                    .into_any_element()
            }
            _ => {
                let body = div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .size_full()
                    .px_2()
                    .text_size(px(theme::text::SM))
                    .text_color(pal.muted_fg);
                match state {
                    Some(State::Failed(error)) => {
                        let action = tile.source.original_action().map(|tooltip| {
                            let source = tile.source.clone();
                            Button::new("open-original-image")
                                .small()
                                .ghost()
                                .label(tile.label)
                                .tooltip(tooltip)
                                .on_click(move |_, window, cx| source.open_original(window, cx))
                        });
                        body.child(error.clone()).children(action)
                    }
                    Some(State::Loading { .. }) => body.child("Loading image…"),
                    None if tile.source.requires_click() => {
                        let source = tile.source.clone();
                        let location = source.location();
                        let label = if tile.label.is_empty() {
                            location.clone()
                        } else {
                            tile.label
                        };
                        body.child(div().max_w_full().truncate().child(label))
                            .child(
                                Button::new("load-image")
                                    .small()
                                    .label("Load image")
                                    .tooltip(location)
                                    .on_click(cx.listener(move |app, _, _, cx| {
                                        linked_image::load(
                                            &app.linked_images,
                                            source.clone(),
                                            true,
                                            cx,
                                        );
                                    })),
                            )
                    }
                    _ => {
                        let source = tile.source.clone();
                        body.child(
                            Button::new("load-preview-image")
                                .small()
                                .ghost()
                                .label("Open image")
                                .on_click(cx.listener(move |app, _, window, cx| {
                                    app.open_picture(source.clone(), window, cx);
                                })),
                        )
                    }
                }
                .into_any_element()
            }
        };
        div()
            .id(("linked-image", index))
            .debug_selector(|| "linked-image".into())
            .relative()
            .h(px(TILE_HEIGHT))
            .min_w_0()
            .bg(pal.card)
            .border_1()
            .border_color(pal.border)
            .rounded(px(8.))
            .overflow_hidden()
            .child(body)
            .child(visibility.tile(tile.source))
            .children(show_actions.then_some(actions))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn finds_a_list_of_image_links_without_touching_the_prose() {
        let text = "Here are the previews →\n\n- [Desktop](/C:/Temp/desktop.png)\n- [Mobile][mobile]\n\n[mobile]: /C:/Temp/mobile.png";
        let blocks = blocks(text);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].links[0].label, "Desktop");
        assert_eq!(blocks[0].links[1].url, "/C:/Temp/mobile.png");
        assert_eq!(
            text[blocks[0].range.clone()].trim_end(),
            "- [Desktop](/C:/Temp/desktop.png)\n- [Mobile][mobile]"
        );
    }

    #[core::prelude::v1::test]
    fn leaves_links_in_prose_and_code_alone() {
        assert!(blocks("See [preview](a.png) for details.").is_empty());
        assert!(blocks("```\n[preview](a.png)\n```").is_empty());
    }

    #[core::prelude::v1::test]
    fn turns_remote_images_in_prose_into_clickable_links() {
        let text = concat!(
            "See ![remote](https://example.com/a.png) or ![][remote], ",
            "alongside ![local](local.png) and `![code](https://example.com/b.png)`.\n\n",
            "[remote]: https://example.com/c.png"
        );
        let drawn = |url: &str| linked_image::drawn(url, Some(Path::new("workspace")));
        assert_eq!(
            label_pictures(text, drawn),
            concat!(
                "See [remote](https://example.com/a.png) or [Load image][remote], ",
                "alongside [![local](local.png)](<local.png>) and `![code](https://example.com/b.png)`.\n\n",
                "[remote]: https://example.com/c.png"
            ),
        );
    }

    #[core::prelude::v1::test]
    fn a_picture_that_is_not_drawn_keeps_its_words() {
        let drawn = |url: &str| linked_image::drawn(url, Some(Path::new("workspace")));
        for (text, seen) in [
            // A badge: the link stays, and nobody draws an SVG from the web.
            (
                "[![CI](https://a.test/ci.svg)](https://a.test/ci) ![](x.svg)",
                "[CI](https://a.test/ci) [Load image](x.svg)",
            ),
            (
                "<p align=\"center\">\n<a href=\"https://a.test\"><img src=\"https://a.test/a.png\" alt=\"Site\"></a>\n<img width=\"9\" src='https://a.test/b.png'>\n<img src=\"c.png\" alt=\"Drawn\"></p>",
                "<p align=\"center\">\n<a href=\"https://a.test\">Site</a>\n<a href=\"https://a.test/b.png\">Load image</a>\n<a href=\"c.png\"><img src=\"c.png\" alt=\"Drawn\"></a></p>",
            ),
            (
                "Text <img src=\"https://a.test/a.png\" alt=\"in line\"> and `<img src=\"https://a.test/a.png\">`",
                "Text <a href=\"https://a.test/a.png\">in line</a> and `<img src=\"https://a.test/a.png\">`",
            ),
            ("<img", "<img"),
            // One that is drawn opens itself, unless it is a link already.
            (
                "![a](<x (1).png> \"T\") [![b](b.png)](https://a.test)",
                "[![a](<x (1).png> \"T\")](<x (1).png>) [![b](b.png)](https://a.test)",
            ),
            (
                "![a][r]\n\n[r]: a\\\\b&c.png",
                "[![a][r]](<a%5Cb%26c.png>)\n\n[r]: a\\\\b&c.png",
            ),
        ] {
            assert_eq!(label_pictures(text, drawn), seen);
        }
    }

    #[core::prelude::v1::test]
    fn caches_finished_messages_for_the_current_workspace() {
        let text = concat!(
            "See ![first][across] for context.\n\n",
            "[Local screenshot](local.png)\n\n",
            "```mermaid\ngraph TD\n```\n\n",
            "See ![second][within] for more.\n\n",
            "[across]: https://example.com/across.png\n",
            "[within]: https://example.com/within.png"
        );
        let workspace = Rc::<Path>::from(Path::new("workspace"));
        let cache = MessageCache::default();
        {
            let first = cache.prepare(text, Some(&workspace), true);
            let second = cache.prepare(text, Some(&workspace), true);
            assert!(std::ptr::eq(&*first, &*second));
            assert_eq!(first.tiles.len(), 1);
            assert!(!first.markdown(text).contains("[Local screenshot]"));
            // References follow the boundaries of the diagram-split Markdown.
            assert!(first.markdown(text).contains("![first][across]"));
            assert!(first.markdown(text).contains("See [second][within]"));
        }
        let remote = cache.prepare(text, None, true);
        assert!(remote.tiles.is_empty());
        assert!(remote.markdown(text).contains("[Local screenshot]"));
    }
}
