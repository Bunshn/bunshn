//! Show standalone image links as a grid in finished chat messages.

use std::{borrow::Cow, cell::RefCell, collections::HashMap, ops::Range, path::Path, rc::Rc};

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

pub(crate) struct Block {
    range: Range<usize>,
    links: Vec<Link>,
}

struct Link {
    url: String,
    label: String,
}

/// Find paragraphs and lists made up entirely of links. Leave links inside prose alone.
pub(crate) fn blocks(text: &str) -> Vec<Block> {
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

/// Give images in prose a clickable label when they require permission to load.
pub(crate) fn click_to_load_links<'a>(text: &'a str, root: Option<&Path>) -> Cow<'a, str> {
    if !text.contains("![") {
        return text.into();
    }
    let Ok(document) = to_mdast(text, &ParseOptions::gfm()) else {
        return text.into();
    };
    let mut pending = vec![&document];
    let mut definitions = HashMap::new();
    let mut images = Vec::new();
    while let Some(node) = pending.pop() {
        match node {
            Node::Definition(definition) => {
                definitions
                    .entry(definition.identifier.as_str())
                    .or_insert(definition.url.as_str());
            }
            Node::Image(_) | Node::ImageReference(_) => images.push(node),
            Node::Link(_) | Node::LinkReference(_) => {}
            node => pending.extend(node.children().into_iter().flatten().rev()),
        }
    }
    let mut links = Cow::Borrowed(text);
    for node in images.into_iter().rev() {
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
        if !Source::from_link(url, root).is_some_and(|source| source.requires_click()) {
            continue;
        }
        let Some(position) = node.position() else {
            continue;
        };
        let start = position.start.offset;
        if text.get(start..start + 2) == Some("![") {
            let label = if alt.is_empty() { "[Load image" } else { "[" };
            links.to_mut().replace_range(start..start + 2, label);
        }
    }
    links
}

/// Collect the images inside the timeline's scroll area during layout.
#[derive(Default)]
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

struct Tile {
    source: Source,
    label: String,
}

impl BunshnApp {
    pub(crate) fn gallery_message(
        &self,
        id: String,
        text: &str,
        blocks: &[Block],
        visibility: &Visibility,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if blocks.is_empty() {
            return self.rich_text(id, text, pal, cx);
        }
        let root = self.image_workspace();
        let mut body = String::new();
        let mut images = Vec::new();
        let mut offset = 0;
        for block in blocks {
            let Some(tiles) = block
                .links
                .iter()
                .map(|link| {
                    Source::from_link(&link.url, root.as_deref()).map(|source| Tile {
                        source,
                        label: link.label.clone(),
                    })
                })
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            body.push_str(&text[offset..block.range.start]);
            images.extend(tiles);
            offset = block.range.end;
        }
        if images.is_empty() {
            return self.rich_text(id, text, pal, cx);
        }
        body.push_str(&text[offset..]);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .when(!body.trim().is_empty(), |d| {
                d.child(self.rich_text(id.clone(), &body, pal, cx))
            })
            .child(self.image_grid(format!("{id}-images"), images, visibility, pal, cx))
            .into_any_element()
    }

    fn image_grid(
        &self,
        id: String,
        tiles: Vec<Tile>,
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
                    .into_iter()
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
            .tooltip("Open in Preview")
            .on_click(cx.listener(move |app, _, window, cx| {
                app.open_image_preview(expand_source.clone(), window, cx);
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
            .child(expand);
        let state = self.linked_images.read(cx).state(&tile.source);
        let show_actions = state.is_some() || !tile.source.requires_click();
        let body = match state {
            Some(State::Ready { image, .. }) => {
                actions = actions.children(image_actions(image, cx));
                contained_image(image.rendered.clone())
                    .w_full()
                    .h(px(TILE_HEIGHT - 2.))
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
                        let source = tile.source.clone();
                        body.child(error.clone()).child(
                            Button::new("open-original-image")
                                .small()
                                .ghost()
                                .label(tile.label)
                                .tooltip(source.original_action())
                                .on_click(move |_, window, cx| source.open_original(window, cx)),
                        )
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
                                .label("Open in Preview")
                                .on_click(cx.listener(move |app, _, window, cx| {
                                    app.open_image_preview(source.clone(), window, cx);
                                })),
                        )
                    }
                }
                .into_any_element()
            }
        };
        div()
            .id(("linked-image", index))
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
        let links = click_to_load_links(text, Some(Path::new("workspace")));
        assert_eq!(
            links,
            concat!(
                "See [remote](https://example.com/a.png) or [Load image][remote], ",
                "alongside ![local](local.png) and `![code](https://example.com/b.png)`.\n\n",
                "[remote]: https://example.com/c.png"
            ),
        );
    }
}
