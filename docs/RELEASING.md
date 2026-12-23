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
   config in `release.toml`) bumps the workspace version, commits `chore: release X.Y.Z`, tags
   `vX.Y.Z` and pushes main and the tag (`--no-push` to keep them local).
4. The tag starts `.github/workflows/release.yml`. It builds `bunshn-X.Y.Z-windows-x86_64.zip` with
   the licence notices (see below) and leaves it on GitHub as a draft release. The notes are links
   to the download and the install steps, then the version's `CHANGELOG.md` section.
5. When CI is green on the release commit, download the draft's archive, start it, then publish the
   draft: `gh release edit vX.Y.Z --draft=false`.

`gh workflow run release.yml` builds the archive without a release; it is then an artifact of the run.
To build the programs yourself, use `pwsh -File scripts/release-build.ps1`: those of a plain
`cargo build --release` name your user folder.
Anyone can check that a download came from this workflow: `gh attestation verify FILE -R Bunshn/bunshn`.

## Licence notices

Every archive ships a `licences/` folder. The workflow gathers it with
`scripts/release-notices.ps1 -Out bunshn-X.Y.Z-<os>-<arch>` (plain `cargo`, no extra tools).

| File in `licences/` | Covers | Source |
|---|---|---|
| `LICENSE-MIT`, `LICENSE-APACHE` | Bunshn | repo root |
| `fonts-Inter-OFL.txt`, `fonts-JetBrainsMono-OFL.txt` | bundled fonts (OFL-1.1) | `bunshn-brand` crate, found with `cargo metadata` |
| `harness-icons-NOTICE.txt` | harness marks (Lobe Icons, MIT, with its licence text) | `crates/bunshn-desktop/assets/harness/NOTICE.txt` |
| `gpui-pre-windows-LICENSE-APACHE.txt` | patched GPUI Windows backend (Apache-2.0) | `vendor/gpui-pre-windows/` |
| `icons-Lucide-LICENSE.txt` | the Lucide icons gpui-kit embeds (ISC) | `gpui-kit-assets` crate |
| `dictation-model-NOTICE.txt` | credit for the Parakeet model (CC BY 4.0), downloaded on first use | written by the script |
| `rust-std-COPYRIGHT.html` | the Rust standard library | the Rust toolchain |
| `THIRD-PARTY-LICENCES.txt` | every Rust crate linked into the Windows binaries, with the licence texts in its package; for a crate packaged without one, its authors and the standard text | `cargo tree -e normal,no-proc-macro --target x86_64-pc-windows-msvc` |

The script fails if a linked crate has no permissive licence choice (the licence rule in
`CLAUDE.md`). Build-time crates (proc-macros, build scripts) are not shipped and not checked:
`option-ext` (MPL-2.0) reaches the build only that way, through `rust-embed-impl`. Data a crate
embeds is not checked (the 2026-12 audit found a GPL-3+ theme inside plantuml-core, since
removed), so read a new dependency's bundled assets by hand. Before a
Linux or macOS release, run it with `-Target <triple>`: there `zed-font-kit` (GPUI fonts) and
`wry` link `dirs`, which pulls `option-ext` (MPL-2.0).
