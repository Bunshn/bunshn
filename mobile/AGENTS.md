# mobile

Android app: Kotlin + Compose (`android/`) over a shared Rust core (`core/`, UniFFI). Root `AGENTS.md` holds too. Build and environment: `README.md`. Plan: `docs/PLAN.md`. Design: `../docs/spec/phone.md`.

- Logic → Rust core, with a test. Kotlin only draws and calls the platform.
- Own workspace, `Cargo.lock`, `deny.toml`: run `cargo` from here. Builds into the checkout's root `target/`.
- `crates/bunshn-protocol` or `bunshn-client` changed → run the checks here too; commit `Cargo.lock` if it changed.
- Licence exception, phone only: `uniffi` crates (MPL-2.0), unmodified, notice in the app; listed in `deny.toml`.
- Release: a commit only in this folder releases the app; with shared crates or desktop in it, scope `(mobile)` if only phone users notice. Never tag `mobile-v*`.

```sh
cargo fmt --all && cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings   # before a commit
```
