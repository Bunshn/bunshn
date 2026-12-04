# Developing Tern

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
| [`CLAUDE.md`](../CLAUDE.md) | rules and the full status, for contributors and agents |
| [`PLAN.md`](PLAN.md) | product and architecture plan, milestones |
| [`TESTING.md`](TESTING.md) | hands-on test script, review brief, measured RAM and CPU |
| [`agent-tools.md`](agent-tools.md) | MCP tools agents get, automations, guardrails |
| [`providers/`](providers) | the verified protocol of each harness |
| [`thread-nesting-options.md`](thread-nesting-options.md) | child threads design |
| [`RELEASING.md`](RELEASING.md) | cutting a release |
| [`SECURITY.md`](../SECURITY.md) | reporting vulnerabilities |
