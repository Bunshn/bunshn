# bunshn-desktop

Native UI on GPUI via `gpui-kit`. A thin view: state lives on the server.

## Rules

- Prefer gpui-kit components over hand-built `div()` widgets.
- Nothing redraws while idle. Never leave an animated element (gpui-kit `Spinner`) on screen when nothing is happening: it redraws the whole window every frame.
- Long lists are virtualised (GPUI `list`, as `diff.rs` does). Never build every row or diff line as an element.
- Sizes come from `theme.rs`: `text::{XS 11, SM 12, MD 13, LG 14, XL 18}`, `glyph::{SM 12, MD 14, XL 28}`. Never literal sizes. Header-row buttons default size, tab toolbar buttons `.small()`, inline row actions `.xsmall()`.
- Window chrome (`chrome.rs`): header spacers are drag areas. Never wrap buttons in one (on Windows a click there is a title-bar click). The rightmost header leaves `reserved_right()` free for the caption buttons.
- Network: no tokio. quinn `runtime-smol` on GPUI's background executor. Requests go through `Env::dispatch`; replies are matched in `net.rs`.
- A new tool panel tab: a `PanelTab` variant (`settings.rs`) plus a render arm in `render_panel` (`panel.rs`).
- Webview is a last resort: only `html.rs` (HTML snapshots) and `preview.rs` (interactive preview). Load lazily and cost nothing when closed.

## Run and test

- Run the app from `target-ui/` (see "Build output" in the root `CLAUDE.md`), never from `target/`.
- `cargo test -p bunshn-desktop`: unit tests.
- `cargo test -p bunshn-desktop --test screens -- --ignored`: screenshot test (Windows, real window; `BUNSHN_UPDATE_SCREENS=1` rewrites `tests/screens/*.png`).
- Dev data with child threads and statuses: `cargo run -p bunshn-server --example ui_seed -- --data-dir DIR` while the server is up.
