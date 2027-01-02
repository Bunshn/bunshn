# Contributing

Thanks for helping. Questions, bugs and ideas all go in [issues](SUPPORT.md); security problems
go through [SECURITY.md](SECURITY.md). Everyone taking part follows the
[code of conduct](CODE_OF_CONDUCT.md).

## Before you start

- Start with [docs/DEVELOPING.md](docs/DEVELOPING.md) for the layout, build and test commands.
  [AGENTS.md](AGENTS.md) holds the project rules and [SPEC.md](SPEC.md) the design.
- With a coding agent there is nothing to set up: Claude Code, Codex, OpenCode, Grok and Antigravity
  load `AGENTS.md` by themselves, and it leads them to the rest (`SPEC.md`, [.agents/](.agents)).
- For anything bigger than a small fix, open an issue first so we can agree the approach.
  Issues labelled `good first issue` or `help wanted` are open for anyone to pick up; say so in
  the issue to avoid two people doing the same work.

## What fits Bunshn

- Native Rust only: no Electron, webview UI, Tauri or JavaScript in the app. A webview is a
  last resort for content Rust cannot render well (today: HTML previews in chat), loaded
  lazily and costing nothing when closed.
- Low memory and CPU: say what a change costs if it adds a dependency, a background task or
  redraws.
- The server owns all state and agent processes; the desktop stays a thin view.
- Protocol changes are append-only (see AGENTS.md, "Rules").
- Dependencies and bundled assets must be permissively licensed (MIT, Apache-2.0, BSD, OFL for
  fonts); no GPL.

## The phone app

`mobile/` is a Cargo workspace of its own: build it as [its README](mobile/README.md) says, and
run the checks below in that folder too, also after a change to the protocol or the client crate.
Logic goes in its Rust core with a test; Kotlin only draws and calls the platform.

## Pull requests

- Open them against `dev`, with a [Conventional Commits](https://www.conventionalcommits.org) title:
  it decides the next version and shows up in the release notes ([RELEASING.md](docs/RELEASING.md)).
- Keep each pull request to one concern, with a short description of what and why.
- On Windows, run `pwsh -File scripts/test-all.ps1` first and say in the description how many tests
  ran, passed and failed: CI tests a pull request on Linux only. Without Windows, run fmt, clippy and
  `cargo test --workspace`, and say so; a maintainer then adds the label `full-ci`.
- For UI changes, add a screenshot or a short recording.
- Bunshn is maintained in spare time: expect a first response within about a week. A pull
  request may be declined if it does not fit the points above, even if it works.

## Licence

By contributing you agree that your work is licensed under MIT OR Apache-2.0, as described in
[docs/ABOUT.md](docs/ABOUT.md).
