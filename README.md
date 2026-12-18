<p align="center">
  <a href="https://bunshn.dev"><img src="./crates/bunshn-desktop/assets/icon/bunshn-256.png" alt="wssh" width="140"></a><br />
  Bunshn - the desktop app for your coding agents.<br />
  <a href="https://bunshn.dev/docs/">View the docs at our website.</a>
</p>

---

Start threads with Claude Code, Codex, OpenCode or Grok Build, watch them work, approve what they do, and review every change, on your machine
or on another one over the network.

Bunshn is written entirely in Rust with a native GPU-drawn UI. It starts fast and stays light on memory and CPU.

## What it does

- **Every agent in one place:** Claude Code, Codex, OpenCode and Grok Build side by side, with
  streamed replies, tool calls, approvals, stop and resume. Switch harness or model mid-thread.
- **Review every change:** a checkpoint per turn, unified or split diffs, revert a file or
  rewind a whole thread.
- **Git built in:** a worktree per thread, commit with a generated message, push, open a pull
  request.
- **Threads that work together:** child threads and forks; agents can start, message and wait on
  other threads and set up automations.
- **Understands your code:** syntax highlighting, language-server diagnostics and hover, a code
  map and symbol search, all also available to agents.
- **Tools beside the chat:** context, activity, diff, files, code, automations and preview tabs,
  plus a terminal per thread.
- **Rich chat:** Markdown, Mermaid diagrams, SVG and HTML previews, images.
- **Overview:** see every agent's activity, cost and waits on one timeline.
- **Remote machines:** pair another machine over QUIC, or reach it over SSH.
- **Dictation:** local speech to text, optionally tidied into a prompt.

New to Bunshn? Read the [user guide](docs/USER_GUIDE.md).

## Platforms

Windows comes first: it is the only platform built and tested in CI. The code also targets
macOS and Linux, but there these features are missing: dictation (microphone capture), HTML
snapshots and the Preview tab (WebView2), the tray icon and hide to tray, OS notifications and
window zoom.

## Build

1. Install [Rust](https://rustup.rs) (the pinned toolchain installs itself) and, on Windows,
   the Visual Studio C++ Build Tools with the Windows SDK, plus CMake.
2. `cargo build --release`
3. Run `target/release/bunshn-desktop`. It starts `bunshn-server` from the same folder when none
   is running. You need the agent CLIs you want to use (`claude`, `codex`, `opencode`, `grok`)
   and `git` on `PATH`; `gh` is optional, for pull requests.

Or hand it to a coding agent:

> Build and run Bunshn from this repository. Follow docs/DEVELOPING.md: install any missing
> prerequisites, run `cargo build --release`, then start `target/release/bunshn-desktop`, and
> tell me which agent CLIs it found.

## More

[User guide](docs/USER_GUIDE.md) · [Developing](docs/DEVELOPING.md) · [Wire protocol](docs/PROTOCOL.md) · [Contributing](CONTRIBUTING.md) · [Help](SUPPORT.md) · [About and acknowledgements](docs/ABOUT.md) ·
[Security](SECURITY.md)

Licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
