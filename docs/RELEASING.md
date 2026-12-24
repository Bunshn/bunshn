# Releasing

You never pick a number or make a tag. [semantic-release](https://semantic-release.gitbook.io) reads the
commit messages and does both; `.github/workflows/release.yml` runs it for every push to two branches:

| Branch | What a push publishes | Who gets it |
|---|---|---|
| `dev` | a test build, `0.5.0-dev.1`, `0.5.0-dev.2`, … (a GitHub pre-release) | installs of a test build, by themselves |
| `main` | a release, `0.5.0` | everyone, at once, and installs of a release by themselves: there is no draft |

```
push ─┬─ CI (lint, test, deps) ────────────┐
      └─ version ── build Windows + Linux ─┴─ attest ── sign ── publish ── (main only) merge main into dev
```

## Which commits release

Bunshn follows [Semantic Versioning](https://semver.org), with one version for every crate. The
largest change since the last release decides:

| Commit | Bump while `0.x` | From `1.0.0` |
|---|---|---|
| `fix:`, `perf:`, `revert:` | patch | patch |
| `feat:` | minor | minor |
| `feat!:`, or a `BREAKING CHANGE:` footer | minor | major |
| `docs:`, `test:`, `ci:`, `chore:`, `refactor:` | no release | no release |

Breaking means a `PROTOCOL_VERSION` bump, or anything that drops data or settings. Append-only protocol
additions are not breaking. The commit's first line becomes a line of the release notes, so write it
for users. For `1.0.0`, remove the `releaseRules` in `.github/release/config.mjs`.

## Steps

1. Work on `dev`, or merge a pull request into it. A new push stops the build of the one before.
2. Download the newest `-dev.N` build from the releases page and try it.
3. Open a pull request from `dev` to `main` and merge it with a **merge commit**. A squash would hide the
   single commits from semantic-release.

If a run fails, nothing was published: fix it with a new push, or re-run the failed jobs.

`gh workflow run release.yml` builds the downloads without a release; they are then artifacts of the run.
`Cargo.toml` always says `0.0.0-dev`; the workflow puts the real version in before it builds.
Test builds use a build cache to be quick. Releases do not: whatever got into a cache would ship.
To build the programs yourself, use `pwsh -File scripts/release-build.ps1`: those of a plain
`cargo build --release` name your user folder.
Anyone can check that a download came from this workflow: `gh attestation verify FILE -R Bunshn/bunshn`.

## Downloads

| File | Made by |
|---|---|
| `bunshn-X.Y.Z-windows-x86_64.zip`, `-setup.exe` | `packaging/windows/package.ps1` (NSIS, `bunshn.nsi`; the runner installs it with choco) |
| `bunshn-X.Y.Z-linux-x86_64.tar.gz`, `.deb` | `packaging/linux/package.sh` (`dpkg-deb`) |

Both take a folder with the two programs and `licences/`, so they also run on your machine. A test
installer beside a real Bunshn: `package.ps1 -Product BunshnTest`, then `...-setup.exe /S /D=FOLDER`.
The `.deb`'s `Depends` is written by hand in `package.sh`; check it when gpui changes.
`scripts/install.ps1` and `install.sh` download from a release and check the SHA-256 GitHub gives for
the file. People run them from `main`, so a change to them reaches users with the next merge there.

## Updates

Bunshn updates itself (`crates/bunshn-desktop/src/update.rs`, `updater.rs`). It looks at GitHub 15
seconds after the start and every 6 hours, with the system's `curl`:

```
GitHub releases ─ newer, same line? ─ signed list ─ download ─ size, SHA-256 ─ "Restart to update"
                                                                                or the next start
  check again ─ unpack ─ both programs answer --version ─ copy the data ─ swap ─ start the new one
      reached its server within 2 minutes ─ yes: done · no: old programs and data come back
```

- **Lines.** The version that runs decides: `X.Y.Z` goes only to a newer `X.Y.Z`, `X.Y.Z-dev.N` only
  to a newer `-dev.N`. To change the line, install the other one by hand. After a release a test
  build waits for the next `-dev.1`.
- **Who.** The setup.exe, the zip, `install.sh` and the tar.gz replace their own folder. The `.deb`,
  and a folder the user may not write to, only say that there is a new version. Builds with another
  version (`0.0.0-dev`), or without a key, never look.
- **Agents.** Nothing is replaced while Bunshn runs. "Restart to update" asks first if agents or
  commands are at work on this computer. A server that this Bunshn did not start is left alone, and
  the update waits until it has ended.
- **Data.** While a new version is on trial, a copy of the files in the data folder is in
  `before-update` there; it comes back if the trial fails, and is deleted if not. After that there
  is no way back but by hand: an older version opens a newer database (columns are only added), but
  may not understand what the newer one wrote. So keep schema changes additive.
- **Contract** with the version before: both programs answer `--version`, and the desktop writes
  `.update/ok` when it was started with `--updated` and has reached its server. An update to a
  version without these is undone.
- **To try it**: `BUNSHN_UPDATE_FEED=http://127.0.0.1:PORT` takes the place of GitHub: `/releases`,
  `/releases/latest`, `/download/vX.Y.Z/FILE`. The signature must be good all the same.

A breaking release (`PROTOCOL_VERSION`) reaches desktops by themselves, but not phones and servers
on other computers: those cannot connect until they are updated too.

### Update key

Every release has a `bunshn-X.Y.Z-update.txt`: the version, and the SHA-256 and size of each file,
signed with Ed25519 (`.github/release/sign.mjs`). Bunshn takes only what a key in
`crates/bunshn-desktop/update-keys.txt` has signed. This protects against files that were changed on
GitHub or on the way, and against an old release under a new number. It does not protect against
someone who can push to `main` or `dev`, or has the key: they can sign. Nor does it notice when
someone keeps new versions from being seen.

To set it up, once:

1. `node .github/release/sign.mjs new-key FILE`, with FILE outside the repository. It prints the
   public key: add it as a line to `update-keys.txt`.
2. On GitHub, Settings > Environments: make `release`, limit its deployment branches to `main` and
   `dev`, and add the environment secret `UPDATE_KEY` with the content of FILE.
3. Keep FILE offline, and nowhere else. GitHub does not show the secret again, and installs trust
   only the keys they were built with: without it, everyone has to install by hand once.
4. Commit and push. The first build with the key must be installed by hand; later ones come by
   themselves.

To change the key, first release a version that lists both, signed with the old one. With no key in
the file releases are not signed; with one but no secret the `sign` job fails, and nothing is
published.

## Licence notices

Every archive ships a `licences/` folder. The workflow gathers it with
`scripts/release-notices.ps1 -Out bunshn-X.Y.Z-<os>-<arch>` (plain `cargo`, no extra tools).

| File in `licences/` | Covers | Source |
|---|---|---|
| `LICENSE-MIT`, `LICENSE-APACHE` | Bunshn | repo root |
| `fonts-Inter-OFL.txt`, `fonts-JetBrainsMono-OFL.txt` | bundled fonts (OFL-1.1) | `bunshn-brand` crate, found with `cargo metadata` |
| `harness-icons-NOTICE.txt` | harness marks (Lobe Icons, MIT, with its licence text) | `crates/bunshn-desktop/assets/harness/NOTICE.txt` |
| `tool-icons-NOTICE.txt` | marks of the well-known tools (Simple Icons, CC0) | `crates/bunshn-desktop/assets/tools/NOTICE.txt` |
| `gpui-pre-windows-LICENSE-APACHE.txt` | patched GPUI Windows backend (Apache-2.0) | `vendor/gpui-pre-windows/` |
| `icons-Lucide-LICENSE.txt` | the Lucide icons gpui-kit embeds (ISC) | `gpui-kit-assets` crate |
| `dictation-model-NOTICE.txt` | credit for the Parakeet model (CC BY 4.0), downloaded on first use | written by the script |
| `rust-std-COPYRIGHT.html` | the Rust standard library | the Rust toolchain |
| `THIRD-PARTY-LICENCES.txt` | every Rust crate linked into the programs of that system, with the licence texts in its package; for a crate packaged without one, its authors and the standard text | `cargo tree -e normal,no-proc-macro --target <triple>` |

The script fails if a linked crate has no permissive licence choice (the licence rule in
`CLAUDE.md`). Build-time crates (proc-macros, build scripts) are not shipped and not checked:
`option-ext` (MPL-2.0) reaches the build only that way, through `rust-embed-impl`. Data a crate
embeds is not checked (the 2026-12 audit found a GPL-3+ theme inside plantuml-core, since
removed), so read a new dependency's bundled assets by hand. GPUI's
fonts would link `option-ext` on Linux and macOS through `dirs`; `vendor/dirs` prevents that.
