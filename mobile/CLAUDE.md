# Bunshn mobile

Phone companion for Bunshn: a shared Rust core (`core/`, UniFFI) under a native Android app
(`android/`, Kotlin + Jetpack Compose). Layout, build and environment: `README.md`. Plan:
`docs/PLAN.md`.

## Rules

- Commits follow Conventional Commits: `feat:`, `fix:`, `docs:`, `refactor:`, `perf:`, `test:`,
  `build:`, `ci:`, `chore:`; `!` marks a breaking change. One change per commit.
- Versions follow Semantic Versioning. The one version is `[workspace.package] version` in
  `Cargo.toml`; never write a version anywhere else. Every build handed to someone is a release
  made by the steps in `docs/RELEASING.md` (version bump, `versionCode` + 1, `chore: release`
  commit, annotated tag `vX.Y.Z`, GitHub release). Never publish an untagged or re-used version.
- Logic goes in the Rust core with a test; Kotlin only draws and calls the platform.
- Wire types come from `bunshn-protocol` (pinned commit of Bunshn/bunshn in `core/Cargo.toml`).
  Never define message types here.
- Dependencies and bundled assets must be permissive (MIT, Apache-2.0, BSD, OFL). No GPL.
- Never commit personal paths, usernames or hostnames.
- British English. Before a commit: `cargo fmt --all`, `cargo test --workspace`,
  `cargo clippy --workspace --all-targets -- -D warnings`.
