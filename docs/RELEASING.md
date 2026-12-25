# Releasing

You never pick a number or make a tag. [semantic-release](https://semantic-release.gitbook.io) reads the
commit messages and does both; `.github/workflows/release.yml` runs it for every push to two branches.

Two products come from this repository, each with its own version, tags and notes:

| Product | Tags |
|---|---|
| desktop and server | `v0.5.0`, `v0.5.0-dev.1` |
| phone app (`mobile/`) | `mobile-v0.2.0`, `mobile-v0.2.0-dev.21` |

| Branch | What a push publishes | Who gets it |
|---|---|---|
| `dev` | test builds, `-dev.N` (GitHub pre-releases) | desktop installs of a test build, by themselves |
| `main` | releases | everyone, at once, and desktop installs of a release by themselves: there is no draft |

The phone app does not update itself: its "Update" button, shown when the computer is newer, opens
<https://bunshn.dev/#mobile>, and the APK is installed by hand.

```
push ─┬─ CI (changes + protocol, lint, test, deps) ──────────────────────────────┐
      └─ version ─┬─ build Windows + Linux ── attest ── sign ─────────────────────┤
                  └─ mobile.yml (check, APK) ── sign-apk ── attest-apk ───────────┴─ publish ─ merge main into dev
```

`publish` is one job: the phone app first, then the desktop. If anything before it fails, neither is
published. So a broken phone build stops a desktop release too.

## Which commits release

Bunshn follows [Semantic Versioning](https://semver.org), with one version for every crate of a
product. The largest change to the product since its last release decides:

| Commit | Bump while `0.x` | From `1.0.0` |
|---|---|---|
| `fix:`, `perf:`, `revert:` | patch | patch |
| `feat:` | minor | minor |
| `feat!:`, or a `BREAKING CHANGE:` footer | minor | major |
| `docs:`, `test:`, `ci:`, `chore:`, `refactor:` | no release | no release |

Breaking means a `PROTOCOL_VERSION` bump (old phones and servers stop working), or anything that drops data or settings. Append-only protocol
additions are not breaking. The commit's first line becomes a line of the release notes, so write it
for users. For `1.0.0`, remove the `releaseRules` in `packaging/release/config.mjs`.

## Which product a commit releases

`packaging/release/products.mjs` decides by the files a commit changes, unless its scope says:

| Commit touches | Releases |
|---|---|
| only `mobile/` | phone app |
| anything else, not shared | desktop |
| `mobile/` and desktop files | both, with the same line; split the commit if it should differ |
| `crates/bunshn-protocol`, `crates/bunshn-client` | both |
| any, with scope `(desktop)` or `(mobile)` | only that one; the scope is left out of the note |
| a shared crate and breaking (`!`) | both, whatever the scope |

A product whose last tag has another `PROTOCOL_VERSION` gets at least a minor release, whatever the
commits are called. When a change to a shared crate means nothing to phone users, write
`feat(desktop):`.

CI's `changes` job fails if a line of `crates/bunshn-protocol/tests/golden.txt` of either product's
last release is gone or changed while `PROTOCOL_VERSION` is the same (`packaging/release/protocol.mjs`).
It does not see a field added to a list at the very end of a message, which looks like something
appended. Lines of `tests/frozen.txt` (the messages that work across versions) must stay exactly,
whatever the protocol number.

GitHub's "latest" release is always a desktop one: installed desktops and the install scripts read
it. `publish` checks it; repair with `gh release edit vX.Y.Z --latest`.

Never make a `mobile-v*` tag by hand. semantic-release reads which channel a tag is on per commit, so
both configurations must keep the same `branches`.

## The first release from this repository

Push `release/next`, which has this work and the rest, after the environments and their secrets are
there. The phone app's two starting tags and the note go with it, in one push. They are on `d0c1417`,
the merge that brought `mobile/` in, so never rebase or squash it.

```sh
git tag mobile-v0.1.0 d0c1417
git tag mobile-v0.2.0-dev.20 d0c1417
git notes --ref semantic-release-mobile-v0.2.0-dev.20 add -m '{"channels":["dev"]}' d0c1417
git push --atomic origin release/next:dev mobile-v0.1.0 mobile-v0.2.0-dev.20 \
  refs/notes/semantic-release-mobile-v0.2.0-dev.20
```

## Steps

1. Work on `dev`, or merge a pull request into it. A push during a run waits for it to end; the older
   run then publishes nothing and the newest one releases everything.
2. Download the newest `-dev.N` build from the releases page and try it.
3. Open a pull request from `dev` to `main` and merge it with a **merge commit**. A squash would hide the
   single commits from semantic-release.

If a run fails before `publish`, nothing was published: fix it with a new push, or re-run the failed
jobs.

### If publish fails

The phone app may be out already, and the failed release may have left its tag behind. A re-run then
releases nothing for that tag, and fails at "Check that the releases are out". First remove what is
left of it (`TAG` is `vX.Y.Z` or `mobile-vX.Y.Z`):

```sh
gh release delete TAG --yes   # the draft, if there is one
git push --delete origin TAG refs/notes/semantic-release-TAG
```

The ruleset "release tags" lets only an admin delete a tag. Then:

- **The branch has not moved:** re-run the failed jobs.
- **It has:** re-running the old run publishes nothing. Re-run **all** jobs of the branch's newest run.
- **Its newest commit is the merge of `main` back into `dev`:** that commit has no run. Push a new one.

## Approving a release

The environments that hold the keys, `release` (desktop) and `release-mobile` (phone), may each
require a reviewer. Leave "Prevent self-review" off, or a sole reviewer cannot approve their own
pushes.

- `sign` waits once the desktop is built, `sign-apk` once CI and the APK are done: one approval for
  each product with a new version, on `dev` too. `publish` waits for both, so rejecting one publishes
  neither.
- Waiting does not count against a job's `timeout-minutes`. GitHub fails it after 30 days.
- A run that waits holds up its branch: newer pushes wait behind it. Approving a run whose commit is
  no longer the newest publishes nothing: reject it, and approve the newer one.

Before you approve, check that:

- the run's commit is the newest of its branch, and the other jobs so far passed;
- you know what changed since the last release, above all in `.github/` and `packaging/release/` (the workflow and `sign.mjs`
  of that commit are what get the key), new or updated dependencies in either `Cargo.lock`, `build.rs`
  files and the Gradle files under `mobile/android`.

`gh workflow run release.yml` builds the downloads without a release; they are then artifacts of the run.
Both `Cargo.toml` and `mobile/Cargo.toml` always say `0.0.0-dev`; the workflow puts the real version in
before it builds. A dependency change in a shared crate needs both lock files.
Test builds use a build cache to be quick. Releases do not: whatever got into a cache would ship.
To build the programs yourself, use `pwsh -File scripts/release-build.ps1`: those of a plain
`cargo build --release` name your user folder.
Anyone can check that a download came from this workflow, run for the branch that releases it
(`refs/heads/dev` for a `-dev.N` build):

```sh
gh attestation verify FILE -R Bunshn/bunshn \
  --signer-workflow Bunshn/bunshn/.github/workflows/release.yml --source-ref refs/heads/main
```

## Downloads

| File | Made by |
|---|---|
| `bunshn-X.Y.Z-windows-x86_64.zip`, `-setup.exe` | `packaging/windows/package.ps1` (NSIS, `bunshn.nsi`; the runner installs it with choco) |
| `bunshn-X.Y.Z-linux-x86_64.tar.gz`, `.deb` | `packaging/linux/package.sh` (`dpkg-deb`) |
| `bunshn-mobile-X.Y.Z-arm64.apk` | `mobile/scripts/android.sh`, signed in `sign-apk` |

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
signed with Ed25519 (`packaging/release/sign.mjs`). A line `protocol N` names the protocol of that
version, so that a client can be warned before it updates a server past what it speaks. Bunshn takes only what a key in
`crates/bunshn-update/update-keys.txt` has signed. This protects against files that were changed on
GitHub or on the way, and against an old release under a new number. It does not protect against
someone who can push to `main` or `dev`, or has the key: they can sign. Nor does it notice when
someone keeps new versions from being seen.

To set it up, once:

1. `node packaging/release/sign.mjs new-key FILE`, with FILE outside the repository. It prints the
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

## Phone app

Android refuses an update whose `versionCode` is not higher, so that is the number of commits of the
whole repository. Never count only those of `mobile/`. Should the app move to a repository of its own
again, add at least 1000, or phones refuse the update.

### Signing key

Two secrets of the environment `release-mobile` (deployment branches `main` and `dev`):
`ANDROID_KEYSTORE` (the keystore file in base64) and `ANDROID_KEYSTORE_PASSWORD`. GitHub does not show
them again, so keep a copy elsewhere: Android updates an app only when the key is the same, and without
it every phone must uninstall and pair again. Every build before 0.2.0-dev.21 has another key: it must
be uninstalled first, then the phone paired again.

`apksigner verify --print-certs FILE` shows for every release the certificate with SHA-256
`e0d43d5d442dc1f4f562b4bc15879a545814750a92687e541befba20c0954282`; `sign-apk` fails on another.

## The way back

Revert the workflow change. Desktop tags, the updater and its key are untouched; delete `mobile-v*`
releases and tags if needed.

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
