# Bunshn mobile

Phone companion for Bunshn: a shared Rust core (`core/`, UniFFI) under a native Android app
(`android/`, Kotlin + Jetpack Compose). Layout, build and environment: `README.md`. Plan:
`docs/PLAN.md`.

## Rules

- Commits follow Conventional Commits: `feat:`, `fix:`, `docs:`, `refactor:`, `perf:`, `test:`,
  `build:`, `ci:`, `chore:`; `!` marks a breaking change. One change per commit. They publish the
  app (`docs/RELEASING.md`): use `feat:` and `fix:` only for what a user notices, and write the
  first line for users, as it becomes the release note.
- Branch from `dev` and push there; each push with a `feat:`, `fix:` or `perf:` publishes a test
  build. Push or merge to `main` only when the user asks for a release: it is published at once.
- Never set a version, make a `v*` tag or a release by hand. `Cargo.toml` stays at `0.0.0-dev`.
- Logic goes in the Rust core with a test; Kotlin only draws and calls the platform.
- Wire types come from `bunshn-protocol` (pinned commit of Bunshn/bunshn in `core/Cargo.toml`).
  Never define message types here.
- Dependencies and bundled assets must be permissive (MIT, Apache-2.0, BSD, OFL). No GPL.
  One exception: the `uniffi` crates (MPL-2.0), unmodified and with their notice in the app.
  `deny.toml` holds the list.
- Never commit personal paths, usernames or hostnames.
- British English. Before a commit: `cargo fmt --all`, `cargo test --workspace`,
  `cargo clippy --workspace --all-targets -- -D warnings`.
