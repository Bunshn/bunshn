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
`pwsh -File scripts/release-notices.ps1 -Out bunshn-X.Y.Z-<os>-<arch>` (plain `cargo tree`, no
extra tools).

| File in `licences/` | Covers | Source |
|---|---|---|
| `LICENSE-MIT`, `LICENSE-APACHE` | Bunshn | repo root |
| `fonts-Inter-OFL.txt`, `fonts-JetBrainsMono-OFL.txt` | bundled fonts (OFL-1.1) | `bunshn-brand` crate, found with `cargo metadata` |
| `harness-icons-NOTICE.txt` | harness marks (Lobe Icons, MIT, with its licence text) | `crates/bunshn-desktop/assets/harness/NOTICE.txt` |
| `gpui-pre-windows-LICENSE-APACHE.txt` | patched GPUI Windows backend (Apache-2.0) | `vendor/gpui-pre-windows/` |
| `icons-Lucide-LICENSE.txt` | the Lucide icons gpui-kit embeds (ISC) | `gpui-kit-assets` crate |
| `dictation-model-NOTICE.txt` | credit for the Parakeet model (CC BY 4.0), downloaded on first use | written by the script |
| `THIRD-PARTY-LICENCES.txt` | every Rust crate linked into the Windows binaries | `cargo tree -e normal,no-proc-macro --target x86_64-pc-windows-msvc` |

The script fails if a linked crate has no permissive licence choice (the licence rule in
`CLAUDE.md`). Build-time crates (proc-macros, build scripts) are not shipped and not checked:
`option-ext` (MPL-2.0) reaches the build only that way, through `rust-embed-impl`. Data a crate
embeds is not checked (the 2026-12 audit found a GPL-3+ theme inside plantuml-core, since
removed), so read a new dependency's bundled assets by hand. Before a
Linux or macOS release, run it with `-Target <triple>`: there `zed-font-kit` (GPUI fonts) and
`wry` link `dirs`, which pulls `option-ext` (MPL-2.0).

The summary is a review aid only: it names each crate's licence, not its copyright
lines or licence text. MIT, Apache-2.0 and BSD require those texts to ship with a binary, so a
compliant archive also needs a full-text file from
[cargo-about](https://github.com/EmbarkStudios/cargo-about) (`cargo about generate`, with an
`about.toml` and a template). The script does not make it yet: add it by hand before publishing.
