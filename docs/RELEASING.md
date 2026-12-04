# Releasing

Bunshn follows [Semantic Versioning](https://semver.org). One version covers every crate
(`[workspace.package] version` in the root `Cargo.toml`); each release is an annotated tag
`vX.Y.Z` on main.

## Which number

While Bunshn is `0.x`:

| Change | Bump | Example |
|---|---|---|
| Fixes only, no new behaviour | patch | 0.2.0 → 0.2.1 |
| Any new feature or visible change | minor | 0.2.1 → 0.3.0 |
| `PROTOCOL_VERSION` bump (old desktops and servers can't talk) | minor, called out in the notes | |

From `1.0.0`: patch for fixes, minor for features, major for a `PROTOCOL_VERSION` bump or
anything that drops data or settings.

Append-only protocol additions are not breaking.

## Steps

1. `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` pass on a clean main.
2. `cargo release minor` (or `patch`/`major`) shows what it would do; add `--execute` to do it.
   [cargo-release](https://github.com/crate-ci/cargo-release) (`cargo install cargo-release`,
   config in `release.toml`) bumps the workspace version, commits `Release X.Y.Z`, tags
   `vX.Y.Z` and pushes main and the tag (`--no-push` to keep them local).
3. `cargo build --release -p bunshn-server -p bunshn-desktop`, then archive both binaries as
   `bunshn-X.Y.Z-<os>-<arch>` (`.zip` on Windows, `.tar.gz` elsewhere).
4. Publish to the `bunshn` project in the release registry with the archive and notes
   (sections: New, Changed, Fixed, Known limitations; say the commit it was built from).

Notes cover changes since the last tag: `git log --oneline vPREV..vX.Y.Z`.
