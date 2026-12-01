# Tern

Rust-only native client/server for coding agents, a t3code-style app.
**Goal:** low RAM/CPU. No HTML, webview, Electron, Tauri, or JS anywhere.

## Layout

```
tern-desktop ──QUIC (or SSH stdio) / postcard frames──▶ tern-server ──▶ agent processes (Codex / Claude / OpenCode)
      └────────── tern-protocol (shared types) ─────────┘
```

| Crate | Role |
|---|---|
| `crates/tern-protocol` | `ClientMsg` / `ServerMsg` serde enums (`#[serde(tag = "type", rename_all = "snake_case")]`), `DEFAULT_ADDR` |
| `crates/tern-server` | tokio + tokio-tungstenite; owns and spawns agent processes |
| `crates/tern-desktop` | native UI on GPUI via `gpui-kit` |

## Commands

```sh
cargo build
cargo run -p tern-server     # ws://127.0.0.1:7878 today; moving to QUIC (docs/PLAN.md §5)
cargo run -p tern-desktop
cargo clippy --workspace --all-targets
cargo fmt --all
```

## Rules

- Toolchain is pinned to 1.100.1 by `rust-toolchain.toml` (gpui-kit needs it). Don't change the global toolchain.
- Edition 2024, workspace resolver 3.
- Every wire message lives in `tern-protocol`, and both sides use it. Don't define message types locally.
- Protocol changes are additive. Add new enum variants and don't rename existing tags.
- The server holds all state and process ownership. The desktop is a thin view.
- Use `anyhow` in binaries. If a library error type is needed, use `thiserror`.
- Async goes in the server only. GPUI has its own executor, so don't put tokio in the desktop crate.
- Prefer gpui-kit components over hand-built `div()` widgets.
- Keep dependencies minimal and check memory cost before adding one.
- Windows dev needs MSVC, VS C++ Build Tools, the Windows SDK, and CMake on PATH.

## Status

- The server echoes prompts. Provider integration is still TODO.
- The desktop doesn't connect to the server yet.
- Next: desktop↔server connection, then agent spawning and delta streaming, then the thread list and chat UI.
