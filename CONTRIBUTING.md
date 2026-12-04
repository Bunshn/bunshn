# Contributing

Thanks for helping. Start with [docs/DEVELOPING.md](docs/DEVELOPING.md) for the layout, build and
test commands; [CLAUDE.md](CLAUDE.md) holds the project rules (also read by coding agents).

- Open an issue before large changes, so we can agree the approach first.
- Keep changes small and focused; one concern per pull request.
- Before opening a pull request, run `cargo fmt --all`,
  `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace`.
- Protocol changes are append-only (see CLAUDE.md, "Rules").
- New dependencies must be permissively licensed (MIT, Apache-2.0, BSD); no GPL.
- Security problems go through [SECURITY.md](SECURITY.md), not public issues.

By contributing you agree that your work is licensed under MIT OR Apache-2.0, as described in
[docs/ABOUT.md](docs/ABOUT.md).
