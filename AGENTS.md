# Bunshn

Rust-only native client/server for coding agents. Product goals: low RAM, low CPU.
No Electron, Tauri, JS app code. Webview: only HTML previews and the user's own app in Preview; lazy, free when closed, never app UI.

```
desktop (GPUI) ─┐                                     ┌─▶ claude / codex / opencode / grok / agy
phone (Kotlin) ─┴─ QUIC or SSH stdio, postcard ─▶ server ─▶ SQLite: state + events (append, broadcast, replay from last_seq)
```

## Read first

| Before you | Read |
|---|---|
| change what a user sees, propose a design | `SPEC.md` → its chapter |
| edit `crates/bunshn-desktop`, `mobile` | `AGENTS.md` in that folder |
| review, merge, push, open a PR, touch CI or release | `.agents/DEV_FLOW.md`, `docs/RELEASING.md` |
| touch a harness / the wire / agent tools | `.agents/providers/` / `docs/PROTOCOL.md` / `docs/agent-tools.md` |
| look for what is built, and where | `grep WORD .agents/STATUS.md` (long: never read whole) |

Docs: `docs/` for people, plain sentences. `.agents/`, `AGENTS.md`, `SPEC.md` for agents, terse. `CLAUDE.md` only imports `AGENTS.md`: never add rules there. Skills: `.agents/skills/`. Dot folder: `rg` needs `--hidden`.

## Work

- State goal and "done" first. Ambiguous in a way that changes the work → ask.
- Do only what was asked. Other problems: report, don't fix.
- Report: tested, not tested, unsure. Red once, green on rerun = a fault: report it.
- Never block the UI thread, poll when idle, or grow without limit. Touching startup, streaming, long chats, idle → measure before and after.
- Input from agents, clients, files, web is untrusted: server checks size, path, access.
- Never in code, logs, commits, screenshots: secrets, tokens, personal paths, usernames, hostnames, private emails.

| Action | Needs |
|---|---|
| push to `dev` | you are the integrator (named by user or orchestrator) + work is reviewed |
| pairing, access, updates, signing, release workflows | review by a second thread |
| dependencies, `build.rs`, Gradle build, merging another person's PR | second-thread review or user's yes |
| stable release, `main`, deleting, GitHub settings, anything else public | user's own yes |

## Crates

| `crates/` | |
|---|---|
| `bunshn-protocol` | all wire types, framing (`u32` LE + bytes, max 16 MiB), `PROTOCOL_VERSION` |
| `bunshn-client` | QUIC client, pinned cert, token hello; feature `smol` (desktop) or `tokio` (server, tests) |
| `bunshn-server` | tokio; all state, all agent processes. `claude.rs`, `codex.rs`, `acp_adapter.rs`, `opencode_http.rs` |
| `bunshn-desktop` | thin view on GPUI via `gpui-kit` |
| `bunshn-update`, `bunshn-changelog` | updates; "What's new" |
| `bunshn-dictate`, `bunshn-speak` | speech to text; text to speech |
| `../mobile/` | Android app over a Rust core; own workspace and lock file |

Data dir: `%APPDATA%\bunshn` (cert, token, `pairing.json`, `bunshn.db`). ALPN `bunshn/1`, one bidirectional stream.

## Commands

```sh
pwsh -File scripts/new-worktree.ps1 NAME -Branch feat/NAME      # one worktree per change, from dev
cargo test -p CRATE --lib MODULE::                              # modules you changed
cargo test -p bunshn-server                                     # fake harnesses; real ones are #[ignore]d
cargo test -p bunshn-server --test integration NAME
cargo test -p bunshn-server --test integration -- end_to_end streamed_text round_trips turns_ user_queue_runs_in_order a_restart_does   # smoke set
cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings
pwsh -File scripts/test-all.ps1                                 # crates the change can affect, with counts (-Package CRATE, -All)
pwsh -File scripts/check.ps1                                    # optional: what CI checks; Linux through WSL
pwsh -File scripts/try.ps1                                      # build and start beside the installed app, own data
cargo run -p bunshn-server -- --data-dir DIR --addr 127.0.0.1:PORT   # never 7878: the installed Bunshn
CARGO_TARGET_DIR=target-ui cargo run -p bunshn-desktop          # from the checkout's root
cargo run -p bunshn-client --example drive --features smol -- --data-dir DIR --path PROJECT [--prompt T]   # headless, against a running server
```

## Tests

| Change | Evidence |
|---|---|
| protocol, storage, git, parsing, limits, permissions, state; any bug there | failing test first |
| screens, animation, install, update, release, speed | proof: screenshot, recording, output, log |
| both | both |

| When | Run |
|---|---|
| building | the new test only |
| before review | changed modules + new tests + smoke set |
| touched permissions, storage, protocol, `run_turn`, `steer`, `send_turn` | + the crate's full suite, once |
| before a PR | `test-all.ps1`, once; result in the description. Branches that go together: once on the combined tree, not on each |
| never as a habit | `-All`: only when what changed cannot be trusted; `weekly.yml` runs everything |

- Report command and count. `0 passed` is not a pass: check the filter.
- One test per rule, lowest level that can fail. Logic: table of cases. Path: one integration test. Extend before adding.
- Drop a test only if others catch the same faults (`cargo mutants -f FILE`), never for being slow.

## Rules

```rust
// Wire: types only in bunshn-protocol. postcard encodes by position: append at the end, never reorder, rename, remove.
enum Request { Old, Older, New /* here */ }
// #[serde(tag = "…")]            never: postcard cannot read it
// breaking change                bump PROTOCOL_VERSION, commit `feat!:`

#[cfg(windows)] use x::only_here;  // used on one OS only → gate the import and the `let` too, or Linux clippy fails

job::contain(child)                // kill a harness with its whole process tree (npm ones sit behind cmd.exe)
```

- State and processes: server only. Tokio: server only; desktop uses quinn `runtime-smol`.
- Errors: `anyhow` in binaries, `thiserror` in libraries that need a type.
- Toolchain 1.100.1, edition 2024, resolver 3; never change the global toolchain. Windows: MSVC, C++ Build Tools, Windows SDK, CMake.
- Dependencies: few; check memory first. Licence of everything linked or bundled, embedded assets too: MIT, Apache-2.0, BSD, ISC, Unlicense, OFL (fonts). No copyleft (GPL, MPL, EPL), nothing proprietary. Build-only crates exempt. `deny.toml` and `release-notices.ps1` check crates, not their assets. Shared crate changed deps → commit `Cargo.lock` and `mobile/Cargo.lock`.
- Build into your checkout's own `target/` (`target-ui/` to run the app), never a shared or other dir. Keep nothing there; never run a test binary or fake harness copied elsewhere.

## Done

- [ ] fmt, clippy clean; tests above pass
- [ ] user sees a change → its `docs/spec/` chapter, same commit
- [ ] feature → one line in `.agents/STATUS.md`; user notices → one plain sentence on top of `crates/bunshn-changelog/src/whats_new.md`
- [ ] Conventional Commit. **The type publishes software:**

```
feat: fix: perf:                     a user of Bunshn notices; first line = release note, written for them
refactor: docs: test: ci: chore:     everything else
feat!:                               breaks protocol, data or settings
feat(desktop): feat(mobile):         protocol/client change that only one app's users notice
```

Never: set a version (`Cargo.toml` stays `0.0.0-dev`), tag `v*` or `mobile-v*`, edit `CHANGELOG.md`, `cargo release`.
