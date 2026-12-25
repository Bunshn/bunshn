# Releasing

> This is how the former `Bunshn/mobile` repository released. Its workflows, in `mobile/.github`,
> do not run here: releases of the app from this repository are not set up yet.

As in [Bunshn](../../docs/RELEASING.md), you never pick a number or
make a tag. [semantic-release](https://semantic-release.gitbook.io) reads the commit messages and does
both; `.github/workflows/release.yml` runs it for every push to two branches:

| Branch | What a push publishes |
|---|---|
| `dev` | a test build, `0.2.0-dev.15`, `0.2.0-dev.16`, … (a GitHub pre-release) |
| `main` | a release, `0.2.0`, at once: there is no draft |

```
push ── version ── CI (check, build APK) ── sign ── publish ── (main only) merge main into dev
```

## Which commits release

The largest change since the last release decides:

| Commit | Bump while `0.x` | From `1.0.0` |
|---|---|---|
| `fix:`, `perf:`, `revert:` | patch | patch |
| `feat:` | minor | minor |
| `feat!:`, or a `BREAKING CHANGE:` footer | minor | major |
| `docs:`, `test:`, `build:`, `ci:`, `chore:`, `refactor:` | no release | no release |

Breaking means that old phones or servers stop working (a new `PROTOCOL_VERSION`), or that settings
are lost. The commit's first line becomes a line of the release notes, so write it for users. For
`1.0.0`, remove the `releaseRules` in `.github/release/config.mjs`.

## Steps

1. Push to `dev`, or merge a pull request into it, and try the newest `-dev.N` build.
2. Open a pull request from `dev` to `main` and merge it with a **merge commit**. A squash would hide
   the single commits from semantic-release.

If a run fails, nothing was published: fix it with a new push, or re-run the failed jobs.

`Cargo.toml` always says `0.0.0-dev`; the workflow puts the real version in before it builds. Android
refuses an update whose `versionCode` is not higher, so that is the number of commits. The tag
`v0.1.0` was made by hand, only for semantic-release to count from: without it, it starts at `1.0.0`.

## Signing key

Two secrets of the repository: `ANDROID_KEYSTORE` (the keystore file in base64) and
`ANDROID_KEYSTORE_PASSWORD`. GitHub does not show them again, so keep a copy elsewhere: Android
updates an app only when the key is the same, and without it every phone must reinstall. Builds up
to 0.2.0-dev.13 had other keys, so they must be uninstalled first.

`apksigner verify --print-certs FILE` shows for every release the certificate with SHA-256
`46783b5e875f12beef7e0a25b442b0209ccd2f485b0ef3bab04b2ea120dfd438`.
