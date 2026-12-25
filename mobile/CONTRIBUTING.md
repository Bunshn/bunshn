# Contributing

Thanks for helping. Questions, bugs and ideas all go in [issues](SUPPORT.md); security problems
go through [SECURITY.md](SECURITY.md). Everyone taking part follows the
[code of conduct](CODE_OF_CONDUCT.md).

- [README.md](README.md) says how to build; [CLAUDE.md](CLAUDE.md) holds the project rules, for
  people and coding agents.
- For anything bigger than a small fix, open an issue first so we can agree the approach.
- Logic goes in the Rust core with a test; Kotlin only draws and calls the platform. Changes to the
  wire protocol go to [Bunshn](https://github.com/Bunshn/bunshn).
- Dependencies and bundled assets must be permissively licensed; `deny.toml` holds the list.

## Pull requests

- Open them against `dev`, with a [Conventional Commits](https://www.conventionalcommits.org) title:
  it decides the next version and shows up in the release notes ([RELEASING.md](docs/RELEASING.md)).
- Keep each pull request to one concern, with a short description of what and why.
- Run `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings` and
  `cargo test --workspace` first; CI runs the same.
- For UI changes, add a screenshot or a short recording.

By contributing you agree that your work is licensed under `MIT OR Apache-2.0`.
