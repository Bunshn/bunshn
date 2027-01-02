# bunshn-desktop

Native UI on GPUI via `gpui-kit`. A thin view: state lives on the server.

## Rules

- Prefer gpui-kit components over hand-built `div()` widgets.
- Nothing redraws while idle, and a spinner never rebuilds the window (`drawn.rs` tests it). Use `sidebar::spinner`, which turns in the finished picture. gpui-kit's `Spinner`, also inside `Button::loading`, builds the whole window again for every frame: only for the moment a click takes.
- Long lists are virtualised (GPUI `list`, as `diff.rs` does). Never build every row or diff line as an element. Put a block around each row (`div().child(row)`), or it is only as wide as its text.
- Sizes come from `theme.rs`: `text::{XS 11, SM 12, MD 13, LG 14, XL 18}`, `glyph::{SM 12, MD 14, XL 28}`. Never literal sizes. Header-row buttons default size, tab toolbar buttons `.small()`, inline row actions `.xsmall()`.
- Text only where the UI does not already say it. Before adding a label, heading, legend, status word or helper sentence, check whether position, grouping, an icon, colour, a control's state or a tooltip already makes it clear; if so, leave the text out. Keep text when a value means nothing without it (a bare number, a switch).
  - No heading that names what its place already shows (the top of a tab is the whole thread).
  - No word repeated on every row of a list; name the group once, or not at all.
  - Say a state only when it is not the normal one ("working", "needs you"; never "idle").
  - Leave out rows and figures that are zero or empty, and anything shown elsewhere on the same screen.
  - A folded card shows a one-line summary; an open card does not repeat it.
  - Explain colour in a tooltip, not a legend. Empty states are a few words, not a sentence about the feature.
- Window chrome (`chrome.rs`): every view starts with a header row, and its text and empty parts are drag areas: there is no title bar to move the window by. Never wrap buttons in one (on Windows a click there is a title-bar click). The rightmost header leaves `reserved_right()` free for the caption buttons.
- Network: no tokio. quinn `runtime-smol` on GPUI's background executor. Requests go through `Env::dispatch`; replies are matched in `net.rs`.
- A new tool panel tab: a `PanelTab` variant (`settings.rs`) plus a render arm in `render_tab_body` (`panel.rs`). Whether a tool is on show, and where, only `place.rs` says.
- `BunshnApp` is drawn by several windows, and GPUI's `update_in`, `defer_in` and `subscribe_in` run in the one that drew last. For it use `update_at`, `defer_at` and `subscribe_at` (`windows.rs`). What is about the chat runs through `show_in_main` (or `to_main`, which raises nothing), what is about a tool through `in_tool` (`toolwin.rs`).
- Raise a window or move the focus as the user presses, never when an answer or an event comes: they may be typing by then (`toolwin.rs`, `late` in its tests). A dialog that an answer opens goes through `open_beside`. Streamed text tells `draw_chat`, not `cx.notify`, which draws every window.
- Webview is a last resort: only `html.rs` (HTML snapshots; `browser.rs` on Linux) `preview.rs` (interactive preview) and `live.rs` (the user's own app, on this computer only: read its rules before a change). Load lazily and cost nothing when closed.

## Run and test

- Run the app from `target-ui/` (see "Build output" in the root `CLAUDE.md`), never from `target/`.
- `cargo test -p bunshn-desktop`: unit tests.
- `cargo test -p bunshn-desktop --test screens -- --ignored`: screenshot test (Windows, real window; `BUNSHN_UPDATE_SCREENS=1` rewrites `tests/screens/*.png`).
- Dev data with child threads and statuses: `cargo run -p bunshn-server --example ui_seed -- --data-dir DIR` while the server is up.
