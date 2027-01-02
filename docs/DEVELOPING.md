# Developing Bunshn

```
bunshn-desktop ──QUIC or SSH stdio, postcard frames──▶ bunshn-server ──▶ claude / opencode / codex / grok / agy
```

| Crate | Role |
|---|---|
| `bunshn-protocol` | wire types and `postcard` framing, shared by both sides |
| `bunshn-client` | QUIC client: fingerprint-pinned TLS, token hello |
| `bunshn-update` | update checks, download, swap and undo, shared by desktop and server |
| `bunshn-changelog` | "What's new": release notes, shared by desktop and phone |
| `bunshn-server` | tokio + quinn server, SQLite state and event log, agent processes, checkpoints, git, terminals, language servers, code index, MCP tools for agents |
| `bunshn-desktop` | the GPUI app (gpui-kit) |
| `bunshn-dictate` | local speech to text (Parakeet TDT, plain Rust) |
| `bunshn-speak` | local text to speech (Kokoro, plain Rust) |

## Run

```sh
cargo build --release
target/release/bunshn-desktop     # starts bunshn-server beside it when none is running
```

Or run them apart: `bunshn-server [--data-dir DIR] [--addr HOST:PORT]`, then `bunshn-desktop [--data-dir DIR]`. The server writes `pairing.json` (address, certificate SHA-256, token) to its data dir (`%APPDATA%\bunshn` on Windows); clients pin that certificate. For another machine run `bunshn-server --addr 0.0.0.0:7878` there and `bunshn-server pair` to show what to enter.

Needs, on the machine that runs the server: the harness CLIs you use (`claude`, `opencode`, `codex`, `grok`, `agy`), `git`, `curl` for pull requests, and optionally language servers on `PATH` (rust-analyzer, typescript-language-server, pyright-langserver, gopls, clangd).

## Develop

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace          # fake harnesses; real smokes are #[ignore]d
```

Before a pull request, on Windows: `pwsh -File scripts/test-all.ps1`, which tests the crates your
changes can affect (`-All`: every crate; needs
[cargo-nextest](https://nexte.st)), and put the counts it prints in the description. GitHub covers
Linux, macOS and the release path, and runs everything, Windows too, on `dev` pushes (what changed),
weekly and for the label `full-ci` (all of it). It runs no Windows test on a pull request without that label.

Toolchain 1.100.1 (pinned). The server builds Luau, which is C++, so a C++ compiler is needed. Windows: MSVC, VS C++ Build Tools, the Windows SDK and CMake on PATH.

Once per clone, turn on the commit checks (dependencies against `deny.toml`, no user folder names):

```sh
cargo install cargo-deny --locked
git config core.hooksPath .githooks
```

A commit that changes `Cargo.toml` or `Cargo.lock` then runs `cargo deny check licenses bans
sources` and is refused if a dependency breaks the licence rule in `AGENTS.md`. A pull that brings
in new dependencies (such as a Dependabot PR merged on GitHub) runs it too, and warns. Run it by
hand at any time with `.githooks/check-deps`.

Any commit is refused if a new line names your user folder.

## Docs

For people:

| | |
|---|---|
| [`USER_GUIDE.md`](USER_GUIDE.md) | how to use Bunshn |
| [`PLAN.md`](PLAN.md) | product and architecture plan, milestones |
| [`TESTING.md`](TESTING.md) | hands-on test script, review brief, measured RAM and CPU |
| [`agent-tools.md`](agent-tools.md) | MCP tools agents get, automations, guardrails |
| [`RELEASING.md`](RELEASING.md) | cutting a release |
| [`SECURITY.md`](../SECURITY.md) | reporting vulnerabilities |
| [`PROTOCOL.md`](PROTOCOL.md) | the wire protocol |

For coding agents that work on Bunshn, terse; `AGENTS.md` leads to the rest, which is in [`.agents/`](../.agents):

| | |
|---|---|
| [`AGENTS.md`](../AGENTS.md) | rules, for contributors and agents (`CLAUDE.md` only imports it) |
| [`SPEC.md`](../SPEC.md) | what Bunshn is meant to be; the chapters are in [`spec/`](spec/README.md) |
| [`DEV_FLOW.md`](../.agents/DEV_FLOW.md) | review, merging, pushing, GitHub checks |
| [`STATUS.md`](../.agents/STATUS.md) | what is built, feature by feature |
| [`providers/`](../.agents/providers) | the verified protocol of each harness |
| [`thread-nesting-options.md`](../.agents/thread-nesting-options.md) | child threads design |
| [`ADDING_A_HARNESS.md`](../.agents/ADDING_A_HARNESS.md) | how to add a coding agent |
