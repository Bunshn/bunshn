# bunshn-desktop

Thin GPUI view via `gpui-kit`; state lives on the server. Root `AGENTS.md` holds too.

## Draw

```rust
// kit component before a hand-built div()
text::{XS 11, SM 12, MD 13, LG 14, XL 18}  glyph::{SM 12, MD 14, XL 28}   // theme.rs; never literal sizes
Button: header row → default · tab toolbar → .small() · inline row action → .xsmall()

list(state, |ix| div().child(row))   // long lists: GPUI `list`, as diff.rs. Never all rows. No div() → row only as wide as its text
sidebar::spinner                     // turns in the finished picture
Spinner, Button::loading             // rebuild the window every frame: only for the moment a click takes
self.draw_chat(cx)                   // streamed text; cx.notify() draws every window
```

Idle → no redraw (`drawn.rs` tests it).

## Windows and focus

`BunshnApp` is drawn by several windows; GPUI's `*_in` run in the one that drew last.

| Not | Use | In |
|---|---|---|
| `update_in`, `defer_in`, `subscribe_in` | `update_at`, `defer_at`, `subscribe_at` | `windows.rs` |
| acting on the chat from any window | `show_in_main`; `to_main` (raises nothing) | `settings_window.rs` |
| acting on a tool | `in_tool` | `toolwin.rs` |
| opening a dialog from an answer | `open_beside` | `main.rs` |

Raise a window or move focus only on the user's press, never on an answer or event: they may be typing (`late` tests in `toolwin.rs`).

Chrome (`chrome.rs`): no title bar. Every view starts with a header row; its text and gaps are drag areas, never around buttons (on Windows a click there hits the title bar). Rightmost header leaves `reserved_right()` free.

## Text

Position, grouping, icon, colour, control state or tooltip already says it → no text. Keep it where a value means nothing alone (bare number, switch).

| No | Instead |
|---|---|
| heading naming its own place | nothing |
| a word on every row | name the group once |
| "idle", "ok" | only states that are not normal |
| zero or empty rows; what the screen shows elsewhere | leave out |
| open card repeating its folded summary | one of them |
| colour legend | tooltip |
| empty state explaining the feature | a few words |

## Where

- New tool: `PanelTab` variant (`settings.rs`) + arm in `render_tab_body` (`panel.rs`). Only `place.rs` says what shows where.
- Network: no tokio; `runtime-smol` on GPUI's background executor. Send by `Env::dispatch`; replies matched in `net.rs`.
- Webview only in `html.rs` (+ `browser.rs`, Linux), `preview.rs`, `live.rs` (user's own app, this computer only: read its rules first). Lazy, free when closed.

## Run

```sh
CARGO_TARGET_DIR=target-ui cargo run -p bunshn-desktop                     # never from target/
cargo test -p bunshn-desktop
cargo test -p bunshn-desktop --test screens -- --ignored                   # Windows, real window; BUNSHN_UPDATE_SCREENS=1 rewrites tests/screens/*.png
cargo run -p bunshn-server --example ui_seed -- --data-dir DIR             # sample threads, while the server is up
```
