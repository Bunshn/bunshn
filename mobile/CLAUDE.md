# Bunshn mobile

Phone companion for Bunshn: a shared Rust core (`core/`, UniFFI) under a native Android app
(`android/`, Kotlin + Jetpack Compose). Layout, build and environment: `README.md`. Plan:
`docs/PLAN.md`. The root `CLAUDE.md`, "How to work" included, holds here too; only what differs is below.

- A Cargo workspace of its own, with its own `Cargo.lock` and `deny.toml`: run `cargo` from this
  folder. It builds into the root `target/`; in a worktree set `CARGO_TARGET_DIR`.
- A change to `crates/bunshn-protocol` or `crates/bunshn-client` also builds here: run the checks
  below, and commit `Cargo.lock` if it changed.
- Logic goes in the Rust core with a test; Kotlin only draws and calls the platform.
- One exception to the licence rule: the `uniffi` crates (MPL-2.0), unmodified and with their
  notice in the app. `deny.toml` holds the list; the exception is for the phone app only.
- Releases from this repo are not set up yet; `docs/RELEASING.md` describes those of the former
  `Bunshn/mobile`.
- Before a commit: `cargo fmt --all`, `cargo test --workspace`,
  `cargo clippy --workspace --all-targets -- -D warnings`.
