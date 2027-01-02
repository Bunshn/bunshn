# Bunshn

Rust-only native client/server for coding agents. Low memory and CPU use are product goals. No Electron, Tauri or JS app code; a webview only for content Rust cannot render well (HTML previews, the user's own web app in Preview), loaded lazily, costing nothing when closed, never for app UI.

**Read before you start:**

| You are about to | Read |
|---|---|
| Change what a user sees, or propose a design | `SPEC.md`, then the chapter it names |
| Work in the desktop or the phone app | `crates/bunshn-desktop/AGENTS.md` or `mobile/AGENTS.md` |
| Review, merge, push, open a pull request, touch CI or a release | `docs/DEV_FLOW.md`, `docs/RELEASING.md` |
| Touch a harness | `docs/providers/` |
| Touch the wire, or agents' tools | `docs/PROTOCOL.md`, `docs/agent-tools.md` |
| Find what is built and in which file | search `docs/STATUS.md`; do not read it whole |

## How to work

- State the goal and what "done" means. If the request can be read in ways that lead to different work, ask.
- Do what was asked and nothing more. Report other problems you find; don't fix them.
- Say what you tested, what you didn't, and what you're unsure of. A check that fails once and passes on a second run is a fault: report it.
- Nothing may block the UI thread, poll when idle or grow without limit. If a change touches startup, streaming, long chats or idle use, measure before and after and report both.
- Treat everything from agents, clients, files and the web as untrusted: check sizes, paths and access on the server.
- Never put secrets, tokens, personal paths, usernames, hostnames or private emails in code, logs, commits or screenshots.

**What needs whom**

| | |
|---|---|
| Pushing to `dev` | Only the integrator, the one thread the user or orchestrator names as such, and only reviewed work |
| Pairing, access, updates, signing, release workflows | A review by a second thread first |
| Dependencies, `build.rs`, the Gradle build, another person's pull request | A second thread's review or the user's yes |
| A stable release, `main`, deleting, GitHub settings, everything else public | The user's own yes |

## Layout

```
bunshn-desktop ──QUIC (or SSH stdio) / postcard frames──▶ bunshn-server ──▶ agent processes (Claude / Codex / OpenCode / Grok)
      └────────── bunshn-protocol (shared types) ─────────┘
```

| Crate | Role |
|---|---|
| `crates/bunshn-protocol` | wire types (`ClientMsg` / `ServerMsg` / `Request` / `Event`), `postcard` frames (`u32` LE length + bytes, max 16 MiB), `PROTOCOL_VERSION` |
| `crates/bunshn-client` | runtime-agnostic QUIC client (quinn), cert pinned by SHA-256, token hello. Feature `smol` (desktop) or `tokio` (server, tests) |
| `crates/bunshn-update` | update checks, download, swap and undo, shared by desktop and server |
| `crates/bunshn-changelog` | "What's new": release notes into the page, shared by desktop and phone |
| `crates/bunshn-server` | tokio + quinn server; SQLite state and event log; owns and spawns agent processes. Providers: `claude.rs`, `codex.rs`, `acp_adapter.rs` (ACP), `opencode_http.rs` |
| `crates/bunshn-dictate` | local speech to text (Parakeet in plain Rust) |
| `crates/bunshn-speak` | local text to speech (Kokoro in plain Rust) |
| `crates/bunshn-desktop` | native UI on GPUI via `gpui-kit`; read `crates/bunshn-desktop/AGENTS.md` first |
| `mobile/` | Android phone app over a Rust core; a Cargo workspace of its own, read `mobile/AGENTS.md` first |

Wire: one bidirectional QUIC stream per connection, ALPN `bunshn/1`. Data dir: `%APPDATA%\bunshn` on Windows (cert, token, `pairing.json`, `bunshn.db`). Every mutation appends to the `events` table and is broadcast; `Hello { last_seq }` replays missed events, otherwise sends a snapshot.

## Commands

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p bunshn-server                        # fake harnesses; real smokes are #[ignore]d
cargo test -p bunshn-server --test integration NAME
cargo test -p bunshn-server --test integration -- end_to_end streamed_text round_trips turns_ user_queue_runs_in_order a_restart_does   # the smoke set
cargo test --workspace                             # every test, without the counts of test-all.ps1; builds the whole desktop
cargo run -p bunshn-server -- --data-dir DIR --addr 127.0.0.1:PORT   # own data and a free port, never 7878: the installed Bunshn has it
CARGO_TARGET_DIR=target-ui cargo run -p bunshn-desktop   # from the checkout's root; pwsh: set $env:CARGO_TARGET_DIR first
pwsh -File scripts/test-all.ps1                    # before a pull request. The full run here: fmt, clippy, build, nextest, counts per suite (-Package CRATE)
pwsh -File scripts/check.ps1                       # optional, to look into a red run: what CI checks, Linux through WSL
pwsh -File scripts/try.ps1                         # build this checkout and start it beside the Bunshn you work in (own data)
gh release list                                    # releases and dev builds; pushes make them (docs/RELEASING.md)
```

Headless end to end: `cargo run -p bunshn-client --example drive --features smol -- --data-dir DIR --path PROJECT_DIR [--prompt T]` against a running server.

## Tests

- **Test first** where input and result are clear (protocol, storage, git actions, parsing, limits, permissions, state changes). Every bug fix there starts with a failing test.
- **Proof** where you have to see it (screens, animation, install, update, release, speed): a screenshot, recording, command output or log. A change with both parts needs both.
- **While building:** only the new test. **Before review:** the tests of the modules you changed (`cargo test -p CRATE --lib MODULE::`), your new tests and the smoke set. **The crate's full suite, once,** if the change touches permissions, storage, protocol, or a path that every prompt takes (`run_turn`, `steer`, the adapters' `send_turn`). **Before a pull request:** `scripts/test-all.ps1`, with its result in the description.
- Report the command and how many tests ran. "0 passed" is not a pass: check the filter.
- One test per rule, at the lowest level that can fail: a table of cases for logic, one integration test per path. Extend a test that is there before you add one beside it. Merge or delete a test only on evidence that others catch the same faults (`cargo mutants -f FILE`), never because it is slow.

## Rules

- Toolchain pinned to 1.100.1 (`rust-toolchain.toml`; gpui-kit needs it). Don't change the global toolchain. Edition 2024, resolver 3.
- Every wire message lives in `bunshn-protocol`; never define message types locally.
- Protocol changes are append-only: postcard encodes variants and fields by position, so add at the end only. Never reorder, rename or remove. No internally tagged enums (`#[serde(tag = ...)]`). Bump `PROTOCOL_VERSION` for breaking changes.
- The server holds all state and process ownership. The desktop is a thin view.
- Tokio is for the server only. The desktop uses quinn's `runtime-smol` (quinn still pulls `tokio` with only `sync`).
- Kill a harness with its whole process tree (`job::contain`): npm harnesses run behind `cmd.exe` on Windows.
- `anyhow` in binaries; `thiserror` if a library needs an error type.
- Keep dependencies minimal; check memory cost first. Licences must be permissive (MIT, Apache-2.0, BSD, ISC, Unlicense, OFL for fonts) for everything linked or bundled, including assets a crate embeds; no GPL, MPL, EPL or other copyleft, no proprietary parts. Build-only crates (proc-macros, build scripts) are exempt. `deny.toml` (cargo-deny, run by the `.githooks` hooks) and `scripts/release-notices.ps1` check crates; neither sees a crate's embedded assets. Bunshn is `MIT OR Apache-2.0`.
- Windows dev needs MSVC, VS C++ Build Tools, the Windows SDK and CMake on PATH.
- Build output: every checkout builds into its own `target/` (and `target-ui/`, only to run the app you use). Never share one between checkouts: no `CARGO_TARGET_DIR` or `target-dir` outside your own, and no other target dir. Make a worktree with `pwsh -File scripts/new-worktree.ps1 NAME -Branch feat/NAME`. Keep nothing of your own in a `target/`, and never copy a test binary or a fake harness elsewhere to run it. More: `docs/DEV_FLOW.md`.

## Done means

1. `cargo fmt --all` and `cargo clippy --workspace --all-targets -- -D warnings` are clean, and the tests above pass.
2. Code that only one system compiles is checked for the others too: an import or variable used only under `#[cfg(windows)]` fails the Linux build.
3. What a user sees has changed: its chapter in `docs/spec/` says so, in the same commit.
4. A shipped feature gets one line in `docs/STATUS.md`. What a user notices also gets one plain sentence at the top of `crates/bunshn-changelog/src/whats_new.md`.
5. Work is on `feat/…` or `fix/…`, branched from `dev`, in its own worktree. Commits use Conventional Commits, and **the type publishes software**: `feat:`, `fix:` and `perf:` only for what a user of Bunshn notices, with a first line written for users; otherwise `refactor:`, `docs:`, `test:`, `ci:`, `chore:`. Breaking: `feat!:`. A change to `bunshn-protocol` or `bunshn-client` releases desktop and phone; the scope `(desktop)` or `(mobile)` picks one.
6. Never set a version, make a `v*` or `mobile-v*` tag, edit `CHANGELOG.md` or run `cargo release`. `Cargo.toml` stays at `0.0.0-dev`. A dependency change in a shared crate needs both lock files, `Cargo.lock` and `mobile/Cargo.lock`.
