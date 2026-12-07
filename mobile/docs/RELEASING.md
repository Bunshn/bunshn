# Releasing

The app follows [Semantic Versioning](https://semver.org) and
[Conventional Commits](https://www.conventionalcommits.org). The version lives in one place:
`[workspace.package] version` in the root `Cargo.toml`. The Android `versionName` reads it.

## Which number

| Change since the last release | Version | Example |
|---|---|---|
| Test build before a release | pre-release `-dev.N`, N counts up | 0.2.0-dev.9 → 0.2.0-dev.10 |
| Only `fix:` commits | patch | 0.2.0 → 0.2.1 |
| Any `feat:` commit | minor | 0.2.1 → 0.3.0 |
| A `!` commit (`feat!:`, `fix!:`): old phones or servers stop working, or settings are lost | minor while `0.x`, major from `1.0.0` | |

A pre-release names the version it leads to: after `0.2.0` with a new feature, test builds are
`0.3.0-dev.1`, `0.3.0-dev.2`, then `0.3.0`.

## Commits

`type: summary` in the imperative, lower case, no full stop. Types: `feat`, `fix`, `docs`,
`refactor`, `perf`, `test`, `build`, `ci`, `chore`. Add `!` for a breaking change and say what
breaks in the body. One change per commit.

## Steps

1. `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` pass.
2. Set `version` in `Cargo.toml`, add 1 to `versionCode` in `android/app/build.gradle.kts`
   (Android refuses an update whose code is not higher), run `cargo check` so `Cargo.lock` follows.
3. `sh scripts/android.sh release`.
4. Commit `chore: release X.Y.Z`, tag it `vX.Y.Z` (annotated, message `Bunshn mobile X.Y.Z`),
   push the branch and the tag.
5. `gh release create vX.Y.Z --verify-tag` with `bunshn-X.Y.Z-arm64.apk`; add `--prerelease` for
   a `-dev.N` version. Notes: sections New, Changed, Fixed, Known limitations, from
   `git log --oneline vPREV..vX.Y.Z`, and the Bunshn server version it needs.

Until the app has its own signing key, each release also carries
`bunshn-X.Y.Z-arm64-upgrade.apk`: the same APK signed with Makepad's public debug key
(`tools/cargo_makepad/debug.keystore` in the Makepad repo, password `android`), so phones that
installed the first Makepad build can update in place.
