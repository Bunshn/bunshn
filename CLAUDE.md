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
| `crates/tern-protocol` | wire types (`ClientMsg` / `ServerMsg` / `Request` / `Event`, plain externally tagged serde enums), `postcard` frame helpers (`encode`/`decode`, async `read_frame`/`write_frame`), `PROTOCOL_VERSION`, `DEFAULT_ADDR`, `ALPN` |
| `crates/tern-client` | runtime-agnostic QUIC client (quinn): fingerprint-pinned TLS, token hello, `connect` -> `ClientTx`/`ClientRx`. Feature `smol` (desktop) or `tokio` (server, tests) |
| `crates/tern-server` | tokio + quinn QUIC server; SQLite (`rusqlite`) state and event log; owns and spawns agent processes. `tern-server [--data-dir DIR] [--addr HOST:PORT]` |
| `crates/tern-desktop` | native UI on GPUI via `gpui-kit`; quinn `runtime-smol` client on GPUI's background executor. `tern-desktop [--data-dir DIR]` |

Wire: one bidirectional QUIC stream per connection (ALPN `tern/1`), frames are `u32` LE length + `postcard` bytes (max 16 MiB). The server keeps its cert, token, `pairing.json` (`{addr, cert_sha256, token}`) and `tern.db` in the data dir (`%APPDATA%	ern` on Windows); the client pins the cert by SHA-256. Every mutation appends to the `events` table and is broadcast; `Hello { last_seq }` replays missed events, otherwise sends a snapshot.

## Commands

```sh
cargo build --workspace
cargo run -p tern-server     # QUIC on udp 127.0.0.1:7878; writes pairing.json to the data dir
cargo run -p tern-desktop    # reads pairing.json from the same data dir
cargo test --workspace       # includes the QUIC integration test in tern-server
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
```

## Rules

- Toolchain is pinned to 1.100.1 by `rust-toolchain.toml` (gpui-kit needs it). Don't change the global toolchain.
- Edition 2024, workspace resolver 3.
- Every wire message lives in `tern-protocol`, and both sides use it. Don't define message types locally.
- Protocol changes are append-only: postcard encodes variants and fields by position, so add new variants and fields at the end only. Never reorder, rename or remove. Internally tagged enums (`#[serde(tag = ...)]`) are unsupported by postcard. Bump `PROTOCOL_VERSION` for breaking changes.
- The server holds all state and process ownership. The desktop is a thin view.
- Use `anyhow` in binaries. If a library error type is needed, use `thiserror`.
- Tokio is for the server only. The desktop uses quinn's `runtime-smol` on GPUI's background executor, with no tokio runtime (quinn still compiles `tokio` with only the `sync` feature; nothing else).
- Prefer gpui-kit components over hand-built `div()` widgets.
- Keep dependencies minimal and check memory cost before adding one.
- Windows dev needs MSVC, VS C++ Build Tools, the Windows SDK, and CMake on PATH.

## Status

- M0 (foundation) done: protocol v1, QUIC transport with pinned cert + token, SQLite event log with snapshot/replay, desktop sidebar of projects and threads with live updates, auto-reconnect.
- M1 server and protocol half done (protocol v2): Claude Code runs as one `claude` child per thread (`crates/tern-server/src/claude.rs`, trait in `provider.rs`), with streamed text (ephemeral `TextDelta`), tool calls, approvals, interrupt, `--resume` after restart, per-project default thread. Verified CLI protocol: `docs/providers/claude-code.md`. Tests use a fake `claude` (`tests/support/fake_claude.rs`, fixtures in `tests/fixtures/claude`); the real smoke test is `cargo test -p tern-server --test integration -- --ignored real_claude`. `TERN_CLAUDE_BIN` overrides the executable.
- M1 desktop half done: `tern-desktop` is split into `sidebar` (projects, threads with status, default thread pinned, New thread, Add project), `timeline` (model, streaming bubble, markdown), `cards` (tool rows, approval cards), `composer` (Send/Stop, model and permission selects). Enter allows and Esc denies the pending approval. Status bar shows the last turn's tokens and cost. Request/response correlation lives in `tern-desktop/src/net.rs`. The pairing UI comes in M5 (the local desktop reads `pairing.json` directly).
- E2E without a GUI: `cargo run -p tern-client --example drive --features smol -- --data-dir DIR --path PROJECT_DIR [--prompt T]` against a running `tern-server` (real `claude`, haiku; allows approvals).
- M2 in progress: OpenCode done through a generic ACP adapter (`acp.rs` JSON-RPC client, `acp_adapter.rs` provider, `opencode.rs` spec; verified protocol in `docs/providers/opencode-acp.md`). One `opencode acp` child per thread, `session/load` resume, model via `session/set_config_option`, permission policy via `OPENCODE_CONFIG_CONTENT`. `TERN_OPENCODE_BIN` overrides the executable. Tests use `fake-acp` (`tests/support/fake_acp.rs`, fixtures in `tests/fixtures/opencode`); real smoke: `cargo test -p tern-server --test integration -- --ignored real_opencode`. Protocol additions (append-only): `Provider::OpenCode`, `Role::System`, `Request::SetThreadProvider`, `Event::PlanUpdated`. Desktop composer has Host, Project, Harness, Model, Permission selects; "New thread" and Ctrl+N open a draft that is created on first send; changing harness mid-thread starts a fresh session with a "Switched to X" note.
- Next: Codex, then Grok Build (see `docs/PLAN.md`). Known desktop gaps: dynamic model lists, no GUI screenshot test.

- UI pass 1 done (docs/screens/pass1-*.png): `theme.rs` (Catppuccin Latte/Mocha mapped onto gpui-kit slots, `palette(cx)` for roles gpui-kit lacks, bundled Inter + JetBrains Mono, Ctrl+Shift+L toggles), `settings.rs` (`desktop.json` in the data dir: theme, sidebar group, global-thread opt-in, details panel), `shell.rs` (52px header, details dock, 24px status bar), `sidebar.rs` (Inbox/Projects/Environment/None, filter chips, nested thread rows). Dev seed with child threads and statuses: `cargo run -p tern-server --example ui_seed -- --data-dir DIR` (run while the server is up). Build the UI into a separate dir with `CARGO_TARGET_DIR=target-ui`.
- UI pass 2 done (docs/screens/pass2-{mocha,latte,approval}.png): `timeline.rs` (bubble for user, gpui-kit markdown with themed code blocks + lang label + copy, `stream_fade` live bubble, grouped work log, plan and turn-state rows, empty states), `cards.rs` (work-log rows with project-relative paths, expandable input/output with "Show N more lines", approval cards with command/cwd or inline diff preview, plan card), `composer.rs` (card with ghost-dropdown selects, round send / square stop). Protocol (append-only): `ToolCall.started_at/finished_at`, `Timeline.plan` (server persists the latest `PlanUpdated` per thread in a `plans` table). `drive --hold` leaves the first approval pending, for screenshots. Not done: message timestamps on hover, git branch in the composer footer (no branch in the protocol), diff line numbers. Pass 3: command palette, settings screen, details panel.
- UI pass 3 done (docs/screens/pass3-{palette,settings,details,settings-latte}.png): `keymap.rs` (the one key table: Ctrl+N/K/P/,/B, Ctrl+Shift+L/D; Esc closes palette or settings), `palette.rs` (gpui-kit `Command` with own fuzzy filter, highlighted matches, Threads/Commands/Projects; "Switch model/harness", "Group by" open a second-level list in the same palette, Esc goes back), `prefs.rs` (settings screen: General, Appearance, Providers; other pages "Coming soon"), `providers.rs` (`<bin> --version` detection on the desktop, background; should come from the server later since harnesses run there). Settings persist in `desktop.json`: UI font size, reduce motion, timestamps, density (sidebar row height), Inbox mode (really changes the Inbox), per-project "New thread opens" (Ctrl+N/New thread selects the default thread or opens a draft; default Fresh), harness enable + default model. Details panel: provider, workspace (`~`/middle ellipsis), status, usage summed over turns seen this session. Header shows the thread title plus project chip (default threads: "default" tag); double-click or palette renames via new `Request::RenameThread` (append-only, server test in `store.rs`). Titles from the first prompt line, 60 chars. Not done: code font and alternate palette settings, branch and "Changes this turn" in details (no protocol data; M3), context-size bar (unknown), plan card position for history (server keeps only the latest plan, so it is at the end; live plans render where first emitted).

- M3 server half done (append-only protocol, still v2): per-project shadow git repo checkpoints (`crates/tern-server/src/checkpoint.rs`, design in `docs/PLAN.md` "M3 checkpoints"), `turns` table, requests `GetTurns` / `GetDiff` / `RevertFile` / `RewindToTurn`, events `TurnCheckpointed` / `FilesReverted` / `ThreadRewound`. The after-snapshot runs before `TurnCompleted` is logged (thread stays Working until then). Tests use the fake claude with `[fs write a=b; rm a; mv a b; bin a]` prompt tags; real smoke: `cargo test -p tern-server --test integration -- --ignored real_claude_checkpoint`. - M3 desktop half done (docs/screens/m3-{diff-turn,diff-all,rewind-confirm,diff-latte}.png): `diff.rs` holds the diff panel (a 640px resizable right dock that replaces the details dock; header toggle and Ctrl+Shift+G, palette "Toggle diff"), the turn list (`GetTurns` on open, connect and `TurnStarted`/`TurnCheckpointed`/`FilesReverted`/`ThreadRewound`), file list plus collapsible per-file sections built from `FileDiff` (own rows, unified only; split is a disabled button), per-file revert (a rename reverts both paths), rewind through a gpui-kit alert dialog, the timeline's "Changed N files · View diff" row, reverted turns muted with a tag, "Edit from here" on a user message (rewind, then the prompt goes into the composer), and "Changes this turn" in the details dock. The diff compares checkpoints, so a reverted file stays listed and gets a "Reverted" tag. Turns are paired with user messages by order. `drive` now reuses an already added project so several turns can run on one thread.
- M4 server half done (append-only protocol, still v2): `Thread.workspace` (`Main` | `Worktree{path,branch}`), `Thread.branch`, `Thread.pr`; requests `CreateWorktree` / `GetGitStatus` / `ListBranches` / `Commit` / `Push` / `CreatePullRequest` / `RemoveWorktree{delete_branch,force}` / `GenerateCommitMessage`; responses `GitStatus` / `Branches` / `PullRequest` / `CommitMessage`; events `GitStatusChanged` (after turn checkpoint, commit, push, worktree change; only in git repos) / `PullRequestCreated`. Code: `git.rs` (git/gh/curl primitives, porcelain parser, GitHub request builder), `workspace.rs` (handlers). Worktrees: `<data>/worktrees/<project-slug>/<thread-slug>` on branch `tern/<slug>`, only before a thread's first turn; the agent cwd is the worktree. Checkpoints: one shadow repo per project but one index per thread (`tern-index-<thread>`), `Target` carries thread and project paths. Tests: `worktree_*` and `git_requests_fail_cleanly` in `tests/integration.rs` (local bare `origin`; PRs only reach the compare URL via `Config.gh_bin` = missing and `Config.github_api = Some("")`).
