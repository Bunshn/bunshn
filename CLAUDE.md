# Bunshn

Rust-only native client/server for coding agents.
**Goal:** low RAM/CPU, native Rust UI. No Electron, Tauri or JS app code. A webview only as a last resort, for content Rust cannot render well (today: HTML previews in chat). It must load lazily, cost nothing when closed, and never host app UI.

## Layout

```
bunshn-desktop ──QUIC (or SSH stdio) / postcard frames──▶ bunshn-server ──▶ agent processes (Claude / Codex / OpenCode / Grok)
      └────────── bunshn-protocol (shared types) ─────────┘
```

| Crate | Role |
|---|---|
| `crates/bunshn-protocol` | wire types (`ClientMsg` / `ServerMsg` / `Request` / `Event`), `postcard` frames (`u32` LE length + bytes, max 16 MiB), `PROTOCOL_VERSION` |
| `crates/bunshn-client` | runtime-agnostic QUIC client (quinn), cert pinned by SHA-256, token hello. Feature `smol` (desktop) or `tokio` (server, tests) |
| `crates/bunshn-server` | tokio + quinn server; SQLite state and event log; owns and spawns agent processes. Providers: `claude.rs`, `codex.rs`, `acp_adapter.rs` (ACP), `opencode_http.rs` |
| `crates/bunshn-dictate` | local speech to text (Parakeet in plain Rust) |
| `crates/bunshn-desktop` | native UI on GPUI via `gpui-kit`; own rules in `crates/bunshn-desktop/CLAUDE.md` |

Wire: one bidirectional QUIC stream per connection, ALPN `bunshn/1`. Data dir: `%APPDATA%\bunshn` on Windows (cert, token, `pairing.json`, `bunshn.db`). Every mutation appends to the `events` table and is broadcast; `Hello { last_seq }` replays missed events, otherwise sends a snapshot.

## Commands

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p bunshn-server                        # fake harnesses; real smokes are #[ignore]d
cargo test -p bunshn-server --test integration NAME
cargo test --workspace                             # before a PR; builds the whole desktop
cargo run -p bunshn-server                         # QUIC on udp 127.0.0.1:7878
CARGO_TARGET_DIR="$(git rev-parse --path-format=absolute --git-common-dir)/../target-ui" cargo run -p bunshn-desktop   # pwsh: set $env:CARGO_TARGET_DIR first
cargo release minor --execute                      # release; needs cargo-release (docs/RELEASING.md)
```

Headless end to end: `cargo run -p bunshn-client --example drive --features smol -- --data-dir DIR --path PROJECT_DIR [--prompt T]` against a running server.

## Rules

- Toolchain pinned to 1.100.1 (`rust-toolchain.toml`; gpui-kit needs it). Don't change the global toolchain. Edition 2024, resolver 3.
- Every wire message lives in `bunshn-protocol`; never define message types locally.
- Protocol changes are append-only: postcard encodes variants and fields by position, so add at the end only. Never reorder, rename or remove. No internally tagged enums (`#[serde(tag = ...)]`). Bump `PROTOCOL_VERSION` for breaking changes.
- The server holds all state and process ownership. The desktop is a thin view.
- Tokio is for the server only. The desktop uses quinn's `runtime-smol` (quinn still pulls `tokio` with only `sync`).
- Kill a harness with its whole process tree (`job::contain`): npm harnesses run behind `cmd.exe` on Windows.
- `anyhow` in binaries; `thiserror` if a library needs an error type.
- Keep dependencies minimal; check memory cost first. Licences must be permissive (MIT, Apache-2.0, BSD, ISC, OFL for fonts) for everything linked or bundled, including assets a crate embeds; no GPL, MPL, EPL or other copyleft, no proprietary parts. Build-only crates (proc-macros, build scripts) are exempt. `deny.toml` (cargo-deny, run by the `.githooks` hooks) and `scripts/release-notices.ps1` check crates; neither sees a crate's embedded assets. Bunshn is `MIT OR Apache-2.0`.
- Never commit personal paths, usernames or hostnames.
- Windows dev needs MSVC, VS C++ Build Tools, the Windows SDK and CMake on PATH.
- Build output (it once filled the disk): exactly two target dirs in the main checkout. `target/` for every build, test and clippy run; `target-ui/` only to run the app you use, so rebuilds are not blocked by Windows locking the running exe. A worktree outside the main checkout needs the main `target/`, through a machine-local `.cargo/config.toml` in a parent folder or `CARGO_TARGET_DIR`. Never invent another target dir. After a big build run `pwsh -File scripts/target-cap.ps1`.

## Done means

1. `cargo fmt --all` and `cargo clippy --workspace --all-targets -- -D warnings` are clean.
2. Tests pass for the crates you touched; new risky logic has a test that fails without it.
3. A shipped feature gets one line in `docs/STATUS.md`.
4. Commits use Conventional Commits (`fix:`, `feat:`, `perf:`, `refactor:`, `docs:`, `test:`).

## Where to look

| | |
|---|---|
| `docs/STATUS.md` | what is built, feature by feature, with file names |
| `docs/PROTOCOL.md` | the wire protocol: transports, framing, handshake, evolution rules, every request and event |
| `docs/providers/` | the verified protocol of each harness |
| `docs/agent-tools.md` | MCP tools agents get, automations |
| `docs/TESTING.md` | hands-on test script, measured RAM and CPU |
| `docs/PLAN.md` | product plan and milestones |
| `docs/RELEASING.md` | cutting a release (`cargo release`) |
