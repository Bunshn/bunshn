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

The phone app updates itself too ("Phone app").

```
push ─┬─ CI (changes + protocol, lint, test, deps) ─────────────────────────────────────┐
      └─ version ─┬─ compile (each program) ── build ── attest ── sign ── install-test ──┤
                  └─ mobile.yml (check, APK) ── sign-apk ── attest, start ───────────────┴─ publish ─ update-test (desktop)
```

On `dev` macOS follows in a run of its own, and no push waits for it ("macOS"):

```
publish ─ start-macos ┄┄ macos-release ─ mac-1 to mac-5 ─ build-macos ─ attest-macos ─ sign-macos ─ add-macos ─ update-test-macos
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
additions are not breaking. The commit's first line becomes a line of the release notes, and users
read it inside the app ("What's new"), so say there what changes for them, in plain words. For `1.0.0`, remove the `releaseRules` in `packaging/release/config.mjs`.

## Which product a commit releases

`packaging/release/products.mjs` decides by the files a commit changes, unless its scope says:

| Commit touches | Releases |
|---|---|
| only `mobile/` | phone app |
| anything else, not shared | desktop |
| `mobile/` and desktop files | both, with the same line; split the commit if it should differ |
| `crates/bunshn-protocol`, `crates/bunshn-client`, `crates/bunshn-changelog` | both |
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
both configurations must keep the same `branches`. The phone app's first tags are on `d0c1417`, the
merge that brought `mobile/` in: never rebase or squash it.

## Steps

1. The integrator pushes reviewed work to `dev`, or merges a pull request into it (`.agents/DEV_FLOW.md`, "Steps").
   Not before the `publish` of the last push's run has ended: that run would then publish
   nothing, and the next one releases everything. Better wait for `update-test` too, the end of the run:
   if it fails, a fix comes first. Never wait for a Mac: "macOS files of ..." and `macos.yml` are other
   runs. The run checks what changed, on Linux and Windows (`scripts/affected.mjs`, `.agents/DEV_FLOW.md` "Steps"), and publishes nothing if that fails.
2. Download the newest `-dev.N` build from the releases page and try it.
3. `node packaging/release/stable-pr.mjs` opens (or updates) the pull request from `dev` to `main`,
   with draft notes for both products. Merging it is the one manual step of a release: use a **merge
   commit**, as a squash would hide the single commits from semantic-release.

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

With GitHub's immutable releases (off) this stays as it is for a draft or a missing release. A tag
whose release was once published could not be used again, even after deleting both.

## The merge back into dev

After a release from `main`, merge `main` into `dev` and push it, or `dev` goes on numbering test
builds of the version that is out. The integrator does this under the user's standing approval for `dev`:

```sh
git fetch origin --tags && git switch --detach origin/dev && git merge --no-ff -m "chore: merge main into dev" origin/main && git push origin HEAD:dev
```

Until then `scripts/check.ps1` fails, and a run on `dev` stops before it builds or publishes anything
(`packaging/release/merged-back.mjs`). The push of the merge starts a new run.

## Who can publish

Nothing waits for approval: a push to `dev` publishes signed test builds, a merge into `main` a
release. So whoever can change those two branches can have anything signed. The environments that
hold the keys, `release` (desktop) and `release-mobile` (phone), are limited to `dev` and `main`, so a
workflow on another branch or a pull request does not get them.

Rulesets let only admins update `dev`. `main` changes through pull requests only, for admins too,
and only with a green `check`, which nobody can bypass. Merging one also needs the admin's bypass of
the rule that only admins update `main`.

Whoever may write to the repository can still:

- create `v*` and `mobile-v*` tags (only changing and deleting them is restricted), which upsets the
  numbering: a release tag that `main` never released stops every release run until an admin deletes
  it (`packaging/release/stray-tags.mjs`; one put straight on a commit of `main` is not noticed);
- create, edit and delete releases, mark one "latest", and replace the files of a published one;
- push other branches, open pull requests, and run, cancel or re-run workflows.

They cannot sign. Installed desktops, `install.ps1` and `install.sh` take only what is signed; a
download by hand checks nothing. `gh attestation verify` (below) does. An old release that is marked
"latest" is still signed, so a first install would take it.

To remove a release or tag that you did not make (admin): look at it first (`gh release view TAG`),
then `gh release delete TAG --yes`. Delete the tag only if it is not yours either:
`git push --delete origin TAG`, and `git tag -d TAG` where it was fetched.

Read what changed before you merge into them, above all in `.github/` and `packaging/release/` (the
workflow and `sign.mjs` of that commit are what get the key), new or updated dependencies in either
`Cargo.lock`, `build.rs` files and the Gradle files under `mobile/android`.

`gh workflow run release.yml` builds the downloads without a release; they are then artifacts of the run.
(With `-f macos=...` it adds to one: "macOS".)
Both `Cargo.toml` and `mobile/Cargo.toml` always say `0.0.0-dev`; the workflow puts the real version in
before it builds. A dependency change in a shared crate needs both lock files.
No build that is signed or published uses a cache, test builds included: whatever got into one
would ship. Never a cache of any kind in a release build job, on `main` or `dev`: not `target/`, not
`~/.cargo` (registry, git, bin), not sccache. Cargo compiles a changed `.crate` from its cache even
with `--locked`: it checks the checksum only when it downloads. Test jobs that publish nothing may cache.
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
| `bunshn-X.Y.Z-dev.N-macos-aarch64.zip` | `packaging/macos/package.sh`: `Bunshn.app` with an ad hoc signature; test builds only |

The scripts take a folder with the programs and `licences/`, so they also run on your machine. A test
installer beside a real Bunshn: `package.ps1 -Product BunshnTest`, then `...-setup.exe /S /D=FOLDER`.
The `.deb`'s `Depends` is written by hand in `package.sh`; check it when gpui changes.

### macOS

Only `dev` has files for macOS, and only for Apple Silicon. They are made in a run of their own, called
"macOS files of vX.Y.Z-dev.N", so a Mac that is slow, missing or failing neither delays nor reddens a
release, nor the next one. When a desktop version is out, the job `start-macos` of its run starts it, as
you can by hand:

```sh
gh workflow run release.yml --ref dev -f macos=X.Y.Z-dev.N
```

This works for v0.5.0-dev.33 or later: the `sign.mjs` of an older one has no `macos` mode, so its run would
fail after the whole build and publish nothing.

That run builds the commit of the release, also when `dev` has moved on. `add-macos` adds the zip and then
its signed list, `bunshn-X.Y.Z-dev.N-macos-update.txt` with its `.sig` (`packaging/release/add-macos.mjs`).
Bunshn on macOS takes only a release that has the list, so one without reads as "Up to date" there. Runs
for two versions may go on at once.

GitHub often has no Mac free: it cancels such a job after 15 minutes ("not acquired by Runner"). That was
4 of 10 Mac jobs in the last days of December 2026, no fewer when nothing else of ours ran. So the run asks
again by itself, 5, 30, 90 and 180 minutes after each refusal (`mac-2` to `mac-5`), and ends after about six
hours. Before each it looks whether the build is still the newest, is out and has no files for macOS
(`packaging/release/macos-again.mjs`); if not, it stops. `build-macos` passes on the one zip that was built. A
run with a refused try is marked as failed even when the files are out: the line below says which builds lack them.

To see which test builds have no files for macOS:

```sh
gh api 'repos/Bunshn/bunshn/releases?per_page=20' --jq '.[] | select(.prerelease and (.tag_name | startswith("v")) and (any(.assets[]; .name | endswith("-macos-update.txt")) | not)) | .tag_name'
```

- **No run, or no Mac in five tries, or the build, its proof or its list fails:** the release has no files for
  macOS. Start the run again with the line above, or `gh run rerun RUN --failed`; neither builds anything for
  another system. Not `--failed` once the release has a macOS file: see the next point. While a run still waits
  for a Mac, a new one for the same version waits for it: cancel the old one first. For a build that is no
  longer the newest it asks only once. Or leave it to the next build. If the protocol changed, Macs cannot talk
  to phones and other computers until they have a build with it.
- **`add-macos` fails:** the release may have the zip without its list. Re-run that one job, which adds what is
  missing and never replaces a file. `--failed` would also repeat a try that got no Mac, and so build another
  zip, which `add-macos` refuses. A new run would build another zip, so it refuses a release
  that has any macOS file. After a damaged upload `add-macos` refuses too, and names the file: delete that by
  hand first, `gh release delete-asset TAG FILE`, then re-run.
- **`update-test-macos` fails:** see "The update test". It asks for a Mac only once; if there was none, re-run
  that one job. The files are out either way.

To re-run one job, and those after it:

```sh
gh run view RUN --json jobs --jq '.jobs[] | "\(.databaseId) \(.name)"'
gh run rerun --job ID
```

**What may be built.** Whoever may write to the repository can start this run, and make a tag and a release
of any name. So `macos-release` believes neither: the release must have its list for Windows and Linux,
signed for that version (`packaging/release/macos-release.mjs`), and the Linux file in it an attestation that
a push to `dev` built it of the tag's commit. Only that commit is built and signed.

The update key is used in one more job for this, `sign-macos`, which like `sign` runs no build and no npm
packages, in the same environment. The token of `add-macos` can write to every release, as GitHub knows no
narrower one; the script adds three files, by name, to the release of its own version and commit. That of
`start-macos` may start, stop and delete any workflow run (`actions: write`, again the narrowest); the job
has no checkout.

The attestation of the zip names the head of `dev` when the run was started, which can be a later commit than
that of the release. So it does not by itself prove which commit the zip was built of: the check in
`macos-release` does.

All this relies on three settings of the repository:

- the environment `release` is limited to the branches `dev` and `main`, and `UPDATE_KEY` is a secret of it
  and nowhere else;
- only admins update `dev`;
- immutable releases are off, or no macOS files can be added to a release that is out.

It is not a workflow file of its own because GitHub starts one by hand, or after another (`workflow_run`),
only if the default branch, `main`, has it, and because the update test and the line under "Who can publish"
accept what `release.yml` built.

`macos.yml` is apart from all this: on a push to `dev` it lints and tests what has changed since that last
passed on a Mac (`scripts/affected.mjs`; once a week everything), and tries the app and its update when the
updater, the start, packaging or the build has changed since that last passed (the list is in its job
`changes`).

### The install scripts

`scripts/install.ps1` and `install.sh` check, with `ssh-keygen -Y verify`, that
`bunshn-X.Y.Z-update.txt.sig` is the signature of `bunshn-X.Y.Z-update.txt` by a key written in the
script; then that the list is of that version, and the size and SHA-256 of the file. People run them
straight from `main` (stable) and `dev` (test builds), so a change reaches users with the push. They
install only releases that have the `.sig`. macOS has a list of its own ("macOS"), and only on test
builds.

`scripts/install.test.mjs` runs the real lines against a web server on the computer, with stand-in
programs and a throwaway key, and tries what they must refuse. CI runs it on every change
(`install.yml`; on macOS from `macos.yml`, which blocks nothing). Before `publish`, the job
`install-test` installs the signed files that are about to go out in the same way, with the real key.
On your computer: `node --test scripts/install.test.mjs` (Windows: with `makensis` on `PATH`).

## Updates

Bunshn updates itself (`crates/bunshn-desktop/src/update.rs`, `updater.rs`). It looks at GitHub 15
seconds after the start and every 6 hours, with the system's `curl`. When GitHub's limit on requests
(60 an hour for one address) stops that, it looks again up to 5 minutes after the limit ends
(`crates/bunshn-protocol/src/limit.rs`); the phone app does at its next opening after that:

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

On macOS (`crates/bunshn-update/src/app.rs`) the same checks hold, and these differ:

- Nothing is written into `Bunshn.app`, as its signature covers all of it. The update folder is
  `~/Library/Application Support/bunshn-app/`, with one folder for each place an app is in.
- The app cannot replace itself. It starts a copy of its `bunshn-updater` from the update folder and
  quits; that waits until the app and its server have ended, checks the download, and swaps the two
  apps in one step. `swap` has the numbers (inodes) of both, which tell after a power cut which is where.
- The new app must also pass `codesign --verify` as `dev.bunshn.desktop`. That finds damage; who made
  it only the signed list says. One with a quarantine mark is not installed.
- It is opened with `open -W`, whose end gives the same code for a quit, a crash and a kill. So only
  `ok` says that a version works.
- An app in Downloads, Desktop or Documents, on a disk image, or run by macOS from a hidden copy asks to
  be moved to Applications. One that macOS does not let the updater replace is not tried again by
  itself; Settings has the reason and the install line.
- While an update is on trial, no app is opened before it is settled. If that cannot be done, or
  Bunshn still runs, the user gets an alert instead.
- `bunshn-updater APP DATA ARGS...` is part of the contract: the updater that began an update also
  settles it, so an older one may be started by a newer app.

The job `update` of `macos.yml` tries all of this between two builds with a throwaway key
(`packaging/macos/update-test.sh`).

A breaking release (`PROTOCOL_VERSION`) reaches desktops by themselves, but not phones and servers
on other computers: those cannot connect until they are updated too.

### Update key

Every release has a `bunshn-X.Y.Z-update.txt`: the version, and the SHA-256 and size of each file,
signed with Ed25519 (`packaging/release/sign.mjs`). Beside it, `bunshn-X.Y.Z-update.txt.sig` is a
signature of that file by the same key in OpenSSH's format, for the install scripts. A line `protocol N` names the protocol of that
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

To change the key, first release a version that lists both, signed with the old one. The keys are also
in `scripts/install.sh` and `install.ps1`, as OpenSSH writes them; the install test fails, and says
which, while they differ. With no key in
the file releases are not signed; with one but no secret the `sign` job fails, and nothing is
published.

## The update test

After a desktop version is published, the job `update-test` installs the version before it of the
same line on a Windows runner, once `gh attestation verify` has shown that this workflow built it,
lets its own updater find, check and install the new one, and waits
until that has reached its server (`scripts/update-test.ps1`; it also runs on your computer). If it
fails the run is red, and nothing is deleted: take the build back. On `dev`, `update-test-macos` does the
same on a Mac (`packaging/macos/release-test.sh`), from the last build that has files for macOS; the first
one with them has nothing to start from, and warns. So does one that a newer build with files for macOS
has overtaken: that is what the old version then downloads, and its own run tests it. To take back only the macOS files, delete the
`-macos-update.txt` of the release first, then the other two. The tests do not try the Linux update,
"Restart to update", the undo of a version that does not work, or the phone app.

It asks GitHub without a token, as installs do, so GitHub's limit per address can fail it on a shared
runner. If nothing is downloaded after a minute, the test starts the old version again, once, and warns
"Restart needed" with the reason from its `desktop.log` (`could not update: ...`; versions before that
line give none). Read it even if the run is green: it may be a fault in the updater. A run that only passes when run again is marked with a warning.
The Mac runners share addresses, so there the limit can be used up for both starts. If GitHub says it is,
the second start gets the list of releases from the job, which has a token; the files still come from
GitHub. Only if that list cannot be served, and the files do come without a token, does the Mac test
end green with the warning "Update not tested". Any other refusal fails it.

## Taking back a test build

- **Still running:** `gh run cancel RUN` before `publish` starts. Not during it: that leaves a tag
  without a release ("If publish fails").
- **Published:** `gh release edit TAG --draft=true` hides it: installs that have not downloaded it
  never see it. Keep the tag, so that its number is not used again. `--draft=false` brings it back.
- **Already downloaded or installed:** installs never go back. Revert or fix on `dev` and push: the
  next `-dev.N` replaces it. A build that cannot update itself has to be installed by hand.

## What's new

Desktop and phone begin with "New for you": the sentences of `crates/bunshn-changelog/src/whats_new.md`,
written by hand with each change a user notices and built into the program. Below it they show the
release notes: the lines under Features ("New"),
Bug Fixes ("Fixed") and Performance Improvements ("Faster") of the releases of their line. Nothing
else of the text is shown, no line of an inner scope (`server`, `scripts`, `ci`, `test`, `docs`), and
no link from it. The notes are not signed: they are only text on a
page, and the updaters never read them. They are asked for when the page is opened, at most every
6 hours (once more when an update turns up that is not kept yet), and kept in `notes.json` in the
data folder.

## Phone app

Android refuses an update whose `versionCode` is not higher, so that is the number of commits of the
whole repository. Never count only those of `mobile/`. Should the app move to a repository of its own
again, add at least 1000, or phones refuse the update. The count rises along each line, not across
them: a stable build can have the number of a test build, or a lower one.

The app looks for `mobile-v*` releases when it is opened (at most every 4 hours), stays on its line as
Bunshn does, and takes only an APK with GitHub's SHA-256, the same package and certificate and a
higher `versionCode` (`mobile/core/src/update.rs`, `AppUpdate.kt`). It installs while it is in the
background and holds nothing, or on "Install". The first builds with this must be installed by hand.
To try it: a debug build takes an address from its file `update-feed` in place of GitHub.

A release without an APK worth downloading is passed over for the next older one that is still newer,
and a download that was no good is not fetched again.

Before anything is published, the job `start-apk` installs the signed APK over the release before it
on an emulator and starts it (`mobile/scripts/start-test.sh`, which also runs on your computer). If it
does not show its first screen or does not stay up, neither product is published. It does not try a
paired app, a real phone or an older Android.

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
| `gpui-pre-linux-LICENSE-APACHE.txt` | patched GPUI Linux backend (Apache-2.0) | `vendor/gpui-pre-linux/` |
| `gpui-pre-macos-LICENSE-APACHE.txt` | patched GPUI macOS backend (Apache-2.0) | `vendor/gpui-pre-macos/` |
| `icons-Lucide-LICENSE.txt` | the Lucide icons gpui-kit embeds (ISC) | `gpui-kit-assets` crate |
| `dictation-model-NOTICE.txt` | credit for the Parakeet model (CC BY 4.0), downloaded on first use | written by the script |
| `rust-std-COPYRIGHT.html` | the Rust standard library | the Rust toolchain |
| `THIRD-PARTY-LICENCES.txt` | every Rust crate linked into the programs of that system, with the licence texts in its package; for a crate packaged without one, its authors and the standard text | `cargo tree -e normal,no-proc-macro --target <triple>` |

The script fails if a linked crate has no permissive licence choice (the licence rule in
`AGENTS.md`). Build-time crates (proc-macros, build scripts) are not shipped and not checked:
`option-ext` (MPL-2.0) reaches the build only that way, through `rust-embed-impl`. Data a crate
embeds is not checked (the 2026-12 audit found a GPL-3+ theme inside plantuml-core, since
removed), so read a new dependency's bundled assets by hand. GPUI's
fonts would link `option-ext` on Linux and macOS through `dirs`; `vendor/dirs` prevents that.
