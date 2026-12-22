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
3. Commit `chore: release X.Y.Z`, tag it `vX.Y.Z` (annotated, message `Bunshn mobile X.Y.Z`),
   push the branch and the tag.
4. The tag makes `.github/workflows/ci.yml` test, build and sign the app, and leave
   `bunshn-X.Y.Z-arm64.apk` on GitHub as a draft release (a pre-release for a `-dev.N` version).
5. The draft's notes are the commits since the last tag. Turn them into sections New, Changed,
   Fixed, Known limitations, add the Bunshn server version it needs, and publish the draft.

## Signing key

Two secrets of the repository: `ANDROID_KEYSTORE` (the keystore file in base64) and
`ANDROID_KEYSTORE_PASSWORD`. GitHub does not show them again, so keep a copy elsewhere: Android
updates an app only when the key is the same, and without it every phone must reinstall. Builds up
to 0.2.0-dev.13 had other keys, so they must be uninstalled first.

`apksigner verify --print-certs FILE` shows for every release the certificate with SHA-256
`46783b5e875f12beef7e0a25b442b0209ccd2f485b0ef3bab04b2ea120dfd438`.
