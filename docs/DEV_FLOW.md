# Dev flow

How work gets from an idea to a release: for whoever reviews, merges, pushes or touches CI. The rules for writing code are in [AGENTS.md](../AGENTS.md); the release machinery is in [RELEASING.md](RELEASING.md).

## Steps

1. **Idea:** one sentence says what a user will notice.
2. **Design:** mockups shown, the user said yes. Small fixes skip this.
3. **Build:** failing test first, or proof. Clippy passes, and the tests that `AGENTS.md` "Tests" asks for. Report written.
4. **Review:** by a second thread. No blockers left; lesser points are on the follow-up list.
5. **Integrate:** the integrator merges the reviewed branch into its local `dev` and runs quick checks: fmt, clippy, the smoke set.
6. **Dev push:** the integrator pushes. GitHub checks, on Linux and Windows, what changed since the last commit that passed (`scripts/affected.mjs`: the changed crates and those that depend on them; everything for the lock file, toolchain, workflows or `vendor/`) and publishes nothing if a check fails, so there is no full run locally. A tree that a pull request passed on Windows too (`full-ci`) is not tested again. A full run: label `full-ci` on a pull request, or `gh workflow run ci.yml --ref dev`; `weekly.yml` does one each week, and while its last run is red every push runs everything (run it again once mended). macOS tests run separately and block nothing.
7. **Try it:** the user tries the test build. A fault goes back to Build.

## What the user has approved

- The user has approved pushing reviewed work to `dev`; the integrator does it (above). Changes
  to pairing, access, updates, signing or release workflows need their second-thread review first.
- It covers merging `main` back into `dev` after a stable release, which the integrator does then
  (`docs/RELEASING.md` "The merge back into dev").
- That approval does not cover changes to dependencies, `build.rs` or the Gradle build, nor merging
  another person's pull request: these need the second-thread review or the user's yes.
- Publishing a stable release, deleting, changing GitHub settings and everything else public need the
  user's own yes.

## Full runs

- **Before a pull request:** `pwsh -File scripts/test-all.ps1`, the full run on Windows; put its result in the description (tests run, passed, failed). GitHub runs no Windows test on a pull request.
- **On GitHub:** a pull request gets Linux (lint, tests, installers), the phone checks and `deps`. A push to `dev` gets Linux and Windows for what changed ("Steps" 6); macOS and the release path run there too. The weekly run and the label `full-ci` run everything.

## Branches

- Three kinds, no staging branch: `main` (stable, only on the user's word), `dev` (test line), `feat/…` or `fix/…` (one per change, each in its own worktree; remove both after release, with the user's yes). The one exception is `set/<date>`, below.
- Integrator: the one thread the user or orchestrator names as such. Only it merges and pushes to `dev`; if that isn't you, never push to `dev`. `main` changes only when the user asks for a release (below). Outside contributors: open a pull request to `dev`; skip the report.
- A red pull request is not merged.
- Push reviewed work when it is done; it never waits more than 3 hours, except for a running release: never push during one, wait for the push's run to end. The runs for macOS are not part of it: never wait for a Mac.
- A set that touches protocol, installer, updater or release workflows first goes through a pull request to `dev`, from a short-lived `set/<date>` branch.

## The builder's report

A file in the reports folder the orchestrator names in the brief. A message only points to it.

```
Branch and commit:
What a user notices:
Test first: test name, failed before, passes now
Proof: file or output
Checks run: command, how many tests ran, result
Not checked:
Risk: protocol, data, security, release, or none
Decision needed: or none
```

## Releases

Commit types publish software (`docs/RELEASING.md`), so choose them by what a user notices.

- Branch from `dev`; "Steps" says how work gets back there. Each push to `dev` with a `feat:`, `fix:` or `perf:` publishes a test build.
- `main` is what users download: a merge there publishes at once, with no draft. The user merges it themselves; when they ask for a release, prepare the pull request (`node packaging/release/stable-pr.mjs`). "Commit and push" means `dev`, through the integrator.
- Merge `dev` into `main` with a merge commit, never a squash: semantic-release needs the single commits.
- `feat:` and `fix:` only for what a user of Bunshn notices; pipelines, tooling and tests are `ci:`, `chore:`, `test:`. The first line becomes the release note, so write it for users.
- Mark a breaking change (`PROTOCOL_VERSION` bump, dropped data or settings) with `!`, as in `feat!:`.
- Two products release from here, desktop/server and the phone app. A commit's files say which (`docs/RELEASING.md`); the scope `(desktop)` or `(mobile)` picks one. A change to `bunshn-protocol` or `bunshn-client` releases both: write `feat(desktop):` when phone users notice nothing.
- A dependency change in a shared crate needs both lock files, `Cargo.lock` and `mobile/Cargo.lock`.
- Never set a version, make a `v*` or `mobile-v*` tag, edit `CHANGELOG.md` or run `cargo release`. `Cargo.toml` stays at `0.0.0-dev`.
- In workflows: pin actions by commit hash, give each job the fewest permissions, and never let a cache into a job whose output is signed or published. Never a cache of any kind in a release build job, on `main` or `dev`: not `target/`, not `~/.cargo` (registry, git, bin), not sccache. Test jobs that publish nothing may cache.

## Build output

It once filled the disk. Every checkout builds into its own `target/` (and `target-ui/`, only to run the app you use, so rebuilds are not blocked by Windows locking the running exe). Never share one between checkouts: no `CARGO_TARGET_DIR` or `target-dir` that points outside your own, and no other target dir. Make a worktree with `pwsh -File scripts/new-worktree.ps1 NAME -Branch feat/NAME` (beside the main checkout, its `target/` copied from a warm one, incremental dev builds; release scripts and CI are not incremental). About 10 GB each; `pwsh -File scripts/target-cap.ps1` (`-DryRun` to look) removes the targets of worktrees that are gone and, over its cap, the longest unused. Keep nothing of your own in a `target/`.
