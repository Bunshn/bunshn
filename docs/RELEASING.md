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

1. Move the `Unreleased` entries in `CHANGELOG.md` under a new `[X.Y.Z] - YYYY-MM-DD` heading, add its
   compare link, change the `[Unreleased]` link to `vX.Y.Z...HEAD`, and commit
   ("docs: changelog for X.Y.Z") on main.
2. `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` pass on a clean main.
3. `cargo release minor` (or `patch`/`major`) shows what it would do; add `--execute` to do it.
   [cargo-release](https://github.com/crate-ci/cargo-release) (`cargo install cargo-release`,
   config in `release.toml`) bumps the workspace version, commits `Release X.Y.Z`, tags
   `vX.Y.Z` and pushes main and the tag (`--no-push` to keep them local).
4. `cargo build --release -p bunshn-server -p bunshn-desktop`, copy both binaries into a folder
   `bunshn-X.Y.Z-<os>-<arch>`, add the licence notices (see below), then archive the folder
   (`.zip` on Windows, `.tar.gz` elsewhere).
5. Publish to the `bunshn` project in the release registry with the archive and notes
   (sections: New, Changed, Fixed, Known limitations; say the commit it was built from).

Notes cover changes since the last tag: `git log --oneline vPREV..vX.Y.Z`. Start from the version's
`CHANGELOG.md` section.

## Licence notices

Every archive ships a `licences/` folder. Gather it with
`pwsh -File scripts/release-notices.ps1 -Out bunshn-X.Y.Z-<os>-<arch>`; it needs
[cargo-license](https://github.com/onur/cargo-license) (`cargo install cargo-license`), a
release-time tool, not a dependency.

| File in `licences/` | Covers | Source |
|---|---|---|
| `LICENSE-MIT`, `LICENSE-APACHE` | Bunshn | repo root |
| `fonts-Inter-OFL.txt`, `fonts-JetBrainsMono-OFL.txt` | bundled fonts (OFL-1.1) | `bunshn-brand` crate, found with `cargo metadata` |
| `harness-icons-NOTICE.txt` | harness marks (Lobe Icons, MIT, with its licence text) | `crates/bunshn-desktop/assets/harness/NOTICE.txt` |
| `gpui-pre-windows-LICENSE-APACHE.txt` | patched GPUI Windows backend (Apache-2.0) | `vendor/gpui-pre-windows/` |
| `THIRD-PARTY-LICENCES.txt` | every Rust dependency, grouped by licence | `cargo license --avoid-dev-deps --avoid-build-deps` |

Read the third-party list before publishing: any licence that is not permissive (for example
GPL, or a weak copyleft such as MPL-2.0 or EPL-2.0) needs a decision first (see the licence rule
in `CLAUDE.md`).

The cargo-license summary is a review aid only: it names each crate's licence, not its copyright
lines or licence text. MIT, Apache-2.0 and BSD require those texts to ship with a binary, so a
compliant archive also needs a full-text file from
[cargo-about](https://github.com/EmbarkStudios/cargo-about) (`cargo about generate`, with an
`about.toml` and a template). The script does not make it yet: add it by hand before publishing.
