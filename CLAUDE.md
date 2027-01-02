# Bunshn

Rust-only native client/server for coding agents.
**Goal:** native Rust UI, light on the machine ("How to work"). No Electron, Tauri or JS app code. A webview only as a last resort, for content Rust cannot render well (today: HTML previews in chat, and the user's own web app in Preview). It must load lazily, cost nothing when closed, and never host app UI.

## How to work

Alignment
- Before you start, state the goal and what "done" means. If the request can be read in ways that lead to different work, ask.
- Do what was asked and nothing more. Report other problems you find; don't fix them.
- Say what you tested, what you didn't, and what you're unsure of.
- The user has approved pushing reviewed work to `dev`; the integrator does it ("Dev flow"). Changes
  to pairing, access, updates, signing or release workflows need their second-thread review first.
- It covers merging `main` back into `dev` after a stable release, which the integrator does then
  (`docs/RELEASING.md` "The merge back into dev").
- That approval does not cover changes to dependencies, `build.rs` or the Gradle build, nor merging
  another person's pull request: these need the second-thread review or the user's yes.
- Publishing a stable release, deleting, changing GitHub settings and everything else public need the
  user's own yes.
- A check that fails once and passes on a second run is a fault: report it, don't just run it again.

Performance
- Low memory and CPU use are product goals. Nothing may block the UI thread, poll when idle or grow without limit.
- If a change touches startup, streaming, long chats or idle use, measure before and after and report both.

Security
- Treat everything from agents, clients, files and the web as untrusted: check sizes, paths and access on the server.
- Never put secrets, tokens, personal paths, usernames, hostnames or private emails in code, logs, commits or screenshots.
- Changes to pairing, access, updates, signing or release workflows need a review by a second thread.

## Dev flow

1. **Idea:** one sentence says what a user will notice.
2. **Design:** mockups shown, the user said yes. Small fixes skip this.
3. **Build:** failing test first, or proof (below). Clippy passes, and the tests that "What to run" asks for. Report written.
4. **Review:** by a second thread. No blockers left; lesser points are on the follow-up list.
5. **Integrate:** the integrator merges the reviewed branch into its local `dev` and runs quick checks: fmt, clippy, the smoke set.
6. **Dev push:** the integrator pushes. GitHub checks, on Linux and Windows, what changed since the last commit that passed (`scripts/affected.mjs`: the changed crates and those that depend on them; everything for the lock file, toolchain, workflows or `vendor/`) and publishes nothing if a check fails, so there is no full run locally. A tree that a pull request passed on Windows too (`full-ci`) is not tested again. A full run: label `full-ci` on a pull request, or `gh workflow run ci.yml --ref dev`; `weekly.yml` does one each week, and while its last run is red every push runs everything (run it again once mended). macOS tests run separately and block nothing.
7. **Try it:** the user tries the test build. A fault goes back to Build.

Test first or proof (a change with both parts needs both)
- **Test first** where input and result are clear: protocol, storage, git actions, parsing, limits, permissions, state changes. Every bug fix there starts with a failing test.
- **Proof** where you have to see it: screens, animation, install, update, release, speed. Give a screenshot, recording, command output or log. "It works" is not proof.

What to run
- **While building:** only the new test. It fails before the change and passes after.
- **Before review:** the tests of the modules you changed (`cargo test -p CRATE --lib MODULE::`), your new tests and the smoke set ("Commands").
- **The full suite of the crate, once, before review:** if the change touches permissions, storage, protocol, or a path that every prompt takes (`run_turn`, `steer`, the adapters' `send_turn`). Such a change can break tests that have nothing to do with it.
- **Before a pull request:** `pwsh -File scripts/test-all.ps1`, the full run on Windows; put its result in the description (tests run, passed, failed). GitHub runs no Windows test on a pull request.
- **On GitHub:** a pull request gets Linux (lint, tests, installers), the phone checks and `deps`. A push to `dev` gets Linux and Windows for what changed ("Dev flow" 6); macOS and the release path run there too. The weekly run and the label `full-ci` run everything.
- Report the command and how many tests ran. "0 passed" is not a pass: check the filter. Never copy a test binary or a fake harness elsewhere to run it: your worktree's `target/` is yours alone.

Which tests to write
- One test per rule, at the lowest level that can fail: a table of cases for logic, one integration test per path and not per case.
- A new test must catch something that no other test does. Extend a test that is there before you add one beside it.
- Merge or delete a test only on evidence that others catch the same faults (`cargo mutants -f FILE`), never because it is slow.

Branches
- Three kinds, no staging branch: `main` (stable, only on the user's word), `dev` (test line), `feat/…` or `fix/…` (one per change, each in its own worktree; remove both after release, with the user's yes). The one exception is `set/<date>`, below.
- Integrator: the one thread the user or orchestrator names as such. Only it merges and pushes to `dev`; if that isn't you, never push to `dev`. `main` changes only when the user asks for a release ("Branches and releases"). Outside contributors: open a pull request to `dev`; skip the report.
- A red pull request is not merged.
- Push reviewed work when it is done; it never waits more than 3 hours, except for a running release: never push during one, wait for the push's run to end. The runs for macOS are not part of it: never wait for a Mac.
- A set that touches protocol, installer, updater or release workflows first goes through a pull request to `dev`, from a short-lived `set/<date>` branch.

Builder's report: a file in the reports folder the orchestrator names in the brief. A message only points to it.

```
Branch and commit:
What a user notices:
Test first: test name, failed before, passes now
Proof: file or output
Checks run: command, how many tests ran, result
Not checked:
Risk: protocol, data, security, release, or none
Decision needed: or none
```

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
| `crates/bunshn-desktop` | native UI on GPUI via `gpui-kit`; own rules in `crates/bunshn-desktop/CLAUDE.md` |
| `mobile/` | Android phone app over a Rust core; a Cargo workspace of its own, rules in `mobile/CLAUDE.md` |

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
- Build output (it once filled the disk): every checkout builds into its own `target/` (and `target-ui/`, only to run the app you use, so rebuilds are not blocked by Windows locking the running exe). Never share one between checkouts: no `CARGO_TARGET_DIR` or `target-dir` that points outside your own, and no other target dir. Make a worktree with `pwsh -File scripts/new-worktree.ps1 NAME -Branch feat/NAME` (beside the main checkout, its `target/` copied from a warm one, incremental dev builds; release scripts and CI are not incremental). About 10 GB each; `pwsh -File scripts/target-cap.ps1` (`-DryRun` to look) removes the targets of worktrees that are gone and, over its cap, the longest unused. Keep nothing of your own in a `target/`.

## Done means

1. `cargo fmt --all` and `cargo clippy --workspace --all-targets -- -D warnings` are clean.
2. The tests that "What to run" asks for pass; the change has its failing-first test, its proof, or both ("Dev flow").
3. A shipped feature gets one line in `docs/STATUS.md`. What a user notices also gets one plain sentence at the top of
   `crates/bunshn-changelog/src/whats_new.md`; the apps show it after the update.
4. Commits use Conventional Commits (`fix:`, `feat:`, `perf:`, `refactor:`, `docs:`, `test:`, `ci:`, `chore:`).

## Branches and releases

Commit types publish software (`docs/RELEASING.md`), so choose them by what a user notices.

- Branch from `dev`; "Dev flow" says how work gets back there. Each push to `dev` with a `feat:`, `fix:` or `perf:` publishes a test build.
- `main` is what users download: a merge there publishes at once, with no draft. The user merges it themselves; when they ask for a release, prepare the pull request (`node packaging/release/stable-pr.mjs`). "Commit and push" means `dev`, through the integrator.
- Merge `dev` into `main` with a merge commit, never a squash: semantic-release needs the single commits.
- `feat:` and `fix:` only for what a user of Bunshn notices; pipelines, tooling and tests are `ci:`, `chore:`, `test:`. The first line becomes the release note, so write it for users.
- Mark a breaking change (`PROTOCOL_VERSION` bump, dropped data or settings) with `!`, as in `feat!:`.
- Two products release from here, desktop/server and the phone app. A commit's files say which (`docs/RELEASING.md`); the scope `(desktop)` or `(mobile)` picks one. A change to `bunshn-protocol` or `bunshn-client` releases both: write `feat(desktop):` when phone users notice nothing.
- A dependency change in a shared crate needs both lock files, `Cargo.lock` and `mobile/Cargo.lock`.
- Never set a version, make a `v*` or `mobile-v*` tag, edit `CHANGELOG.md` or run `cargo release`. `Cargo.toml` stays at `0.0.0-dev`.
- In workflows: pin actions by commit hash, give each job the fewest permissions, and never let a cache into a job whose output is signed or published. Never a cache of any kind in a release build job, on `main` or `dev`: not `target/`, not `~/.cargo` (registry, git, bin), not sccache. Test jobs that publish nothing may cache.

## Where to look

| | |
|---|---|
| `docs/spec/` | the design: what each part should be, why, and what is not built |
| `docs/STATUS.md` | what is built, feature by feature, with file names |
| `docs/PROTOCOL.md` | the wire protocol: transports, framing, handshake, evolution rules, every request and event |
| `docs/providers/` | the verified protocol of each harness |
| `docs/agent-tools.md` | MCP tools agents get, automations |
| `docs/TESTING.md` | hands-on test script, measured RAM and CPU |
| `docs/PLAN.md` | product plan and milestones |
| `docs/RELEASING.md` | how pushes become releases (semantic-release) |
