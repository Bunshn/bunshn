# Dev flow

For reviewing, merging, pushing, CI. Code rules: [AGENTS.md](../AGENTS.md). Release machinery: [RELEASING.md](../docs/RELEASING.md).

## Steps

```
idea      one sentence: what a user will notice
design    picture → user's yes                     (small fix: skip)
build     test first or proof, clippy, report      feat/… or fix/…, own worktree
review    second thread, no blockers left          lesser points → follow-up list
integrate integrator: merge --no-ff into local dev; fmt, clippy, smoke set
push      integrator: dev → GitHub checks → test build published (nothing if one fails)
try       user tries it; fault → build
```

## Who may

| Action | Who |
|---|---|
| merge and push to `dev` | the integrator: one thread, named by user or orchestrator; reviewed work only |
| merge `main` back into `dev` after a stable release | the integrator ([how](../docs/RELEASING.md#the-merge-back-into-dev)) |
| pairing, access, updates, signing, release workflows | after a second thread's review |
| dependencies, `build.rs`, Gradle build, another person's PR | after a second thread's review or the user's yes |
| `main`, stable release, deleting, GitHub settings, anything else public | the user's own yes |

"Commit and push" from the user = `dev`, through the integrator. Outside contributors: PR to `dev`, no report.

## Branches

| Branch | |
|---|---|
| `main` | stable; a merge publishes at once, no draft. The user merges; on request prepare the PR: `node packaging/release/stable-pr.mjs`. Merge commit, never squash |
| `dev` | test line; each push with `feat:`, `fix:`, `perf:` publishes a test build |
| `feat/…`, `fix/…` | one per change; branch and worktree removed after release, with the user's yes |
| `set/<date>` | short-lived; a set touching protocol, installer, updater or release workflows goes to `dev` by PR |

No staging branch. A red PR is not merged.

## Pushing

- Reviewed work waits at most 3 hours.
- Never push while a push's Release run is going: that one would publish nothing. Wait for its end.
- Never wait for a Mac.

## What GitHub runs

| Trigger | Runs |
|---|---|
| PR | Linux (lint, tests, installers), phone checks, `deps`. No Windows tests: run `test-all.ps1` yourself |
| push to `dev` | Linux + Windows for what changed since the last green commit (`scripts/affected.mjs`; everything for lock file, toolchain, workflows, `vendor/`), release path; macOS apart: the same choice, counted from its own last pass; blocks nothing |
| label `full-ci`, `gh workflow run ci.yml --ref dev`, `weekly.yml` | everything |

With the server's tests, `test` is several jobs per system (nextest `--partition`, `affected.mjs` `split`): together every test, each once. A tree that passed a PR with `full-ci` is not tested again. Weekly run red on Linux or Windows → every push runs everything; mended → run it again. Red on the Mac → everything there, until a push passes.

Workflows: pin actions by commit hash; fewest permissions per job; no cache (`target/`, `~/.cargo`, sccache) in any job whose output is signed or published, on `main` or `dev`. Test jobs may cache.

## Builder's report

A file in the folder the brief names; the message only points to it.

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

## Build output

```sh
pwsh -File scripts/new-worktree.ps1 NAME -Branch feat/NAME   # beside the main checkout, target/ copied from a warm one
pwsh -File scripts/target-cap.ps1 -DryRun                    # then without: drops targets of gone worktrees and, over the cap, the longest unused
```

About 10 GB per checkout. It once filled the disk. `target-ui/` exists because Windows locks a running exe. Dev builds are incremental; release scripts and CI are not. On Windows `new-worktree.ps1` also sets the linker `rust-lld.exe` (a changed line in the server: 8 s, not 16). A worktree without it: copy `.cargo/config.toml` from one that has it; the next build is a full one. Never set a linker for a single command: cargo builds everything again, each way.
