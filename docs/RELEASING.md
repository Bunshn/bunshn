# Releasing

Tern follows [Semantic Versioning](https://semver.org). One version covers every crate
(`[workspace.package] version` in the root `Cargo.toml`); each release is an annotated tag
`vX.Y.Z` on main.

## Which number

While Tern is `0.x`:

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
2. `scripts/release.ps1 minor` (or `patch`/`major`; add `-Push` to push main and the tag).
   It bumps the version, builds release `tern-server` and `tern-desktop`, zips both to
   `target/dist/tern-X.Y.Z-windows-x64.zip`, commits `Release X.Y.Z` and tags `vX.Y.Z`.
3. Publish to the `tern` project in the release registry with the zip and notes
   (sections: New, Changed, Fixed, Known limitations; say the commit it was built from).

Notes cover changes since the last tag: `git log --oneline vPREV..vX.Y.Z`.
