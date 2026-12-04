# Tern

A native, Rust-only client/server app for coding agents, in the style of t3code. The UI is
GPUI (no Electron, no HTML UI); the server owns every agent process, so the desktop can drive
this machine, another one over QUIC, or one over SSH.

```
tern-desktop ──QUIC or SSH stdio, postcard frames──▶ tern-server ──▶ claude / opencode / codex / grok
```

| Crate | Role |
|---|---|
| `tern-protocol` | wire types and `postcard` framing, shared by both sides |
| `tern-client` | QUIC client: fingerprint-pinned TLS, token hello |
| `tern-server` | tokio + quinn server, SQLite state and event log, agent processes, checkpoints, git, terminals, language servers, code index, MCP tools for agents |
| `tern-desktop` | the GPUI app (gpui-kit) |
| `tern-dictate` | local speech to text (Parakeet TDT, plain Rust) |

## What it does

- **Harnesses:** Claude Code, OpenCode, Codex, Grok Build; streamed text, tool calls, approvals, stop, resume, switching harness or model mid-thread.
- **Changes:** a checkpoint per turn, unified/split diff, revert a file, rewind a thread.
- **Git:** worktree per thread, commit (with a generated message), push, pull request.
- **Threads:** child threads and forks, archive and settle, a global orchestrator thread; agents can spawn, message and wait on threads and set up automations through Tern's MCP tools.
- **Code:** syntax highlighting (chat and Files), language-server diagnostics and hover, a tree-sitter code map, symbol search and outline; the same tools reach agents over MCP.
- **Tools panel:** Context, Activity, Diff, Files, Code, Automations; a terminal drawer per thread.
- **Chat:** Markdown, Mermaid and PlantUML diagrams, SVG; HTML previews use WebView2 (Windows), only while one is shown.
- **Remote:** pair other machines over QUIC, or reach them over SSH.
- **Dictation:** local speech to text, optionally tidied by a harness.

## Run

```sh
cargo build --release
target/release/tern-desktop     # starts tern-server beside it when none is running
```

Or run them apart: `tern-server [--data-dir DIR] [--addr HOST:PORT]`, then `tern-desktop [--data-dir DIR]`. The server writes `pairing.json` (address, certificate SHA-256, token) to its data dir (`%APPDATA%\tern` on Windows); clients pin that certificate. For another machine run `tern-server --addr 0.0.0.0:7878` there and `tern-server pair` to show what to enter.

Needs, on the machine that runs the server: the harness CLIs you use (`claude`, `opencode`, `codex`, `grok`), `git`, optionally `gh` for pull requests and language servers on `PATH` (rust-analyzer, typescript-language-server, pyright-langserver, gopls, clangd).

## Develop

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace          # fake harnesses; real smokes are #[ignore]d
```

Toolchain 1.100.1 (pinned). Windows: MSVC, VS C++ Build Tools, the Windows SDK and CMake on PATH.

## Docs

| | |
|---|---|
| [`CLAUDE.md`](CLAUDE.md) | rules and the full status, for contributors and agents |
| [`docs/PLAN.md`](docs/PLAN.md) | product and architecture plan, milestones |
| [`docs/TESTING.md`](docs/TESTING.md) | hands-on test script, review brief, measured RAM and CPU |
| [`docs/agent-tools.md`](docs/agent-tools.md) | MCP tools agents get, automations, guardrails |
| [`docs/providers/`](docs/providers) | the verified protocol of each harness |
| [`docs/thread-nesting-options.md`](docs/thread-nesting-options.md) | child threads design |
| [`SECURITY.md`](SECURITY.md) | reporting vulnerabilities |

## Licence

Tern is licensed under either of [Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your
option. Bundled fonts (Inter, JetBrains Mono) are under the SIL Open Font License
(`crates/tern-desktop/assets/fonts/*-OFL.txt`); harness marks are from Lobe Icons (MIT,
`crates/tern-desktop/assets/harness/NOTICE.txt`); `vendor/gpui-pre-windows` is Apache-2.0,
patched as described in `vendor/README.md`. Dictation downloads NVIDIA's Parakeet TDT 0.6B v3
weights (CC-BY-4.0) on first use.

Unless you state otherwise, any contribution you submit for inclusion in Tern is dual licensed
as above, without any additional terms or conditions.
