## What and why

## How it was tested

`pwsh -File scripts/test-all.ps1` (Windows): tests run / passed / failed:

- [ ] `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` and the tests of the crates I touched pass
- [ ] Protocol changes, if any, are append-only
- [ ] `feat`/`fix` commits that only one of desktop and phone users notice say so: `(desktop)` or `(mobile)`
