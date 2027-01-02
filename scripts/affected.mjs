// What CI has to run (ci.yml `changes`). Prints `name=value` lines for $GITHUB_OUTPUT.
//
// pull_request: the crates whose files changed against the base, and those that depend on them; on
// Linux only, as Windows is tested on the developer's computer (scripts/test-all.ps1).
// push: nothing, if this very tree has passed; else what changed since the last commit that passed.
// Anything else, the label `full-ci`, a red weekly run, or any doubt: everything.
// `node scripts/affected.mjs local`, for scripts/test-all.ps1: the cargo packages that this checkout's
// changes against origin/dev can affect, uncommitted and new files too.
// `node scripts/affected.mjs mac`, for macos.yml: what changed since the last commit that passed there.
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { pathToFileURL } from "node:url";

const ALL = "all";
const WINDOWS = "windows-latest";
const LINUX = "ubuntu-22.04";

/** `count` jobs that together run what `args` chooses, each test in one of them (nextest `--partition`).
 * `first`: of the jobs of a system, the one that also runs the doc tests and saves the cache. */
const split = (os, part, args, count, first) =>
  Array.from({ length: count }, (_, i) => ({
    os,
    part: count > 1 ? `${part} ${i + 1}/${count}` : part,
    args: [args, count > 1 ? `--partition slice:${i + 1}/${count}` : ""].filter(Boolean).join(" "),
    first: first && i === 0,
  }));
// With the server's tests: what takes longest is shared among several computers. On Windows they also
// build less, as one kind of job builds only what the integration tests need.
const ON_WINDOWS = [...split(WINDOWS, "unit", "--lib --bins --examples", 2, true), ...split(WINDOWS, "integration", '--test "*"', 3, false)];
const ON_LINUX = split(LINUX, "all", "", 2, true);
/** What ci.yml calls a job of `tests`. */
export const jobName = ({ os, part }) => `test (${os}, ${part})`;

/** The crates of this repo that a Cargo.toml depends on, however it says so. */
export const named = (toml) =>
  [...toml.matchAll(/^[ \t]*(?:\[[^\]\n]*dependencies\.)?(bunshn-[a-z0-9-]+)[ \t]*[=.\]]|package[ \t]*=[ \t]*["'](bunshn-[a-z0-9-]+)["']/gm)].map((m) => m[1] ?? m[2]);

/** Each crate with the crates it depends on. */
export function dependencies(root) {
  const names = (file) => named(readFileSync(file, "utf8"));
  const crates = {};
  for (const name of readdirSync(`${root}/crates`)) {
    if (existsSync(`${root}/crates/${name}/Cargo.toml`)) crates[name] = names(`${root}/crates/${name}/Cargo.toml`);
  }
  return { crates, mobile: names(`${root}/mobile/core/Cargo.toml`) };
}

/** What the changed files ask for. A path that is not known here asks for everything. */
export function affected(files, { crates, mobile }) {
  const changed = new Set();
  let phone = false;
  let install = false;
  for (const f of files) {
    const crate = /^crates\/([^/]+)\/(.*)$/.exec(f);
    if (crate) {
      // A manifest can turn features of shared dependencies on or off for the other crates too.
      if (!(crate[1] in crates) || crate[2] === "Cargo.toml") return ALL;
      if (/^(AGENTS|CLAUDE|README)\.md$/.test(crate[2])) continue;
      changed.add(crate[1]);
      // The installers' test reads the keys, and the packages take the icons.
      if (f === "crates/bunshn-update/update-keys.txt" || f.startsWith("crates/bunshn-desktop/assets/icon/")) install = true;
    } else if (f.startsWith("mobile/")) {
      if (!f.endsWith(".md")) phone = true;
    } else if (/^(packaging\/|scripts\/(install|update-test)[^/]*$)/.test(f)) {
      install = true;
    } else if (
      // Read by no test of a pull request; the `changes` and `deps` jobs, which always run, check some.
      !/^(docs\/|\.agents\/|[^/]+\.md$|\.github\/.*\.md$|LICENSE|\.gitignore$|deny\.toml$|\.githooks\/|scripts\/(check|check-linux|try|target-cap|release-build|release-notices)\.(ps1|sh|mjs)$)/.test(f)
    ) {
      return ALL;
    }
  }
  for (let grew = true; grew; ) {
    grew = false;
    for (const [name, deps] of Object.entries(crates)) {
      if (!changed.has(name) && deps.some((d) => changed.has(d))) {
        changed.add(name);
        grew = true;
      }
    }
  }
  if (mobile.some((d) => changed.has(d))) phone = true;
  return { crates: [...changed].sort(), mobile: phone, install };
}

/** The job outputs for a result of `affected`. `full`: with Windows, which a pull request leaves out. */
export function outputs(result, event, full = event !== "pull_request") {
  const all = result === ALL;
  const crates = all ? [] : result.crates;
  const run = all || crates.length > 0;
  const many = all || crates.includes("bunshn-server");
  const onLinux = many ? ON_LINUX : split(LINUX, "all", "", 1, true);
  const onWindows = many ? ON_WINDOWS : split(WINDOWS, "all", "", 1, true);
  return {
    // Never empty: GitHub drops an empty output, which would look like a lost one.
    packages: !run ? "none" : all ? "--workspace" : crates.map((c) => `-p ${c}`).join(" "),
    tests: JSON.stringify({ include: full ? [...onWindows, ...onLinux] : onLinux }),
    // For `lint` and `install`.
    systems: JSON.stringify(full ? [WINDOWS, LINUX] : [LINUX]),
    install: String(all || result.install),
    // On a push, release.yml calls mobile.yml itself.
    mobile: String(event !== "push" && (all || result.mobile)),
  };
}

const git = (...args) => execFileSync("git", ["-c", "core.quotePath=false", ...args], { encoding: "utf8", maxBuffer: 1 << 26 }).trim();
const api = (path) =>
  JSON.parse(execFileSync("gh", ["api", `repos/${process.env.GITHUB_REPOSITORY}/${path}`], { encoding: "utf8", maxBuffer: 1 << 26 }));
const diff = (from) => git("diff", "--name-only", "--no-renames", from, "HEAD", "--").split("\n").filter(Boolean);
const isAncestor = (sha) => {
  try {
    execFileSync("git", ["merge-base", "--is-ancestor", sha, "HEAD"], { stdio: "ignore" });
    return true;
  } catch {
    return false;
  }
};
// The check of a push is `ci / check` of release.yml's run. The run as a whole may be red for the release.
const passed = (run) => succeeded(run, "ci / check");

/** Whether the jobs of a pull request's run tested everything on Windows: only a full run does. */
export const ranWindows = (jobs) =>
  ON_WINDOWS.every((part) => jobs.some((j) => j.conclusion === "success" && j.name === jobName(part)));

const succeeded = (run, job) =>
  api(`actions/runs/${run.id}/jobs?per_page=100`).jobs.some((j) => j.name === job && j.conclusion === "success");

/** The last weekly run that ended. */
function lastWeekly() {
  try {
    return api("actions/workflows/weekly.yml/runs?status=completed&per_page=1").workflow_runs[0];
  } catch (error) {
    // GitHub does not know the workflow until it is on main.
    if (String(error.stderr).includes("HTTP 404")) return undefined;
    throw error;
  }
}

/** Whether the last weekly run found what the runs of pushes let through. Its Mac is macos.yml's affair. */
function weeklyRed() {
  const last = lastWeekly();
  return Boolean(last) && !succeeded(last, "full / check");
}

/** Of macos.yml's `runs`, newest first, the one to count from. If the last weekly run did not pass on a
 * Mac, or had none, only a run begun after it counts: the first one after it then tests everything. */
export const lastMacPass = (runs, weekly, ok, known) => {
  const after = weekly && !ok(weekly, "mac / macos") ? weekly.updated_at : "";
  return runs.find((r) => r.created_at > after && known(r.head_sha) && ok(r, "macos"));
};

/** For a push, on a Mac: what has not passed there yet. */
function sinceMacPass(deps) {
  const branch = encodeURIComponent(process.env.GITHUB_REF_NAME);
  const runs = api(`actions/workflows/macos.yml/runs?event=push&branch=${branch}&per_page=50`).workflow_runs;
  const last = lastMacPass(runs, lastWeekly(), succeeded, isAncestor);
  if (!last) throw new Error("no commit that passed on a Mac since the last weekly run");
  console.error(`changed since ${last.head_sha}, which passed on a Mac`);
  return affected(diff(last.head_sha), deps);
}

/** For a push: what has not passed yet. */
function sinceLastPass(deps) {
  if (weeklyRed()) throw new Error("the last weekly run failed; run weekly.yml again once it is mended");
  const tree = git("rev-parse", "HEAD^{tree}");
  const pushes = (query) => api(`actions/workflows/release.yml/runs?event=push&per_page=50${query}`).workflow_runs;
  // This tree has passed already, on dev or main.
  const same = pushes("").find((r) => r.head_commit?.tree_id === tree && passed(r));
  if (same) {
    console.error(`this tree passed in run ${same.id}`);
    return { crates: [], mobile: false, install: false };
  }
  // Not the commit before this push: its run may have failed or been replaced in the queue.
  const branch = encodeURIComponent(process.env.GITHUB_REF_NAME);
  const last = pushes(`&branch=${branch}`).find((r) => isAncestor(r.head_sha) && passed(r));
  if (!last) throw new Error("no earlier commit that passed");
  // A pull request that passed with this tree, against that commit, and on Windows too: without the
  // label `full-ci` it did not, and this push then tests. Its run's name has the merge commit
  // that was tested (ci.yml run-name). A workflow can give its run any name, so: not from a fork, and
  // only the run of a head that is part of this push and a parent of the commit it names.
  for (const run of api("actions/workflows/ci.yml/runs?event=pull_request&status=success&per_page=50").workflow_runs) {
    const merge = /^#\d+ @([0-9a-f]{40}) /.exec(run.display_title)?.[1];
    if (!merge || run.head_repository?.full_name !== process.env.GITHUB_REPOSITORY || !isAncestor(run.head_sha)) continue;
    const commit = api(`git/commits/${merge}`);
    if (commit.tree.sha === tree && commit.parents[0]?.sha === last.head_sha && commit.parents[1]?.sha === run.head_sha &&
      ranWindows(api(`actions/runs/${run.id}/jobs?per_page=100`).jobs)) {
      console.error(`this tree passed in pull request run ${run.id}`);
      return { crates: [], mobile: false, install: false };
    }
  }
  console.error(`changed since ${last.head_sha}, which passed`);
  return affected(diff(last.head_sha), deps);
}

/** What `cargo` is to run for this checkout, as in `packages` of `outputs`. Throws when it is not known. */
export function local(root, base = "origin/dev") {
  const at = (...args) => git("-C", root, ...args).split("\n").filter(Boolean);
  const [from] = at("merge-base", base, "HEAD");
  const files = [...at("diff", "--name-only", "--no-renames", from, "--"), ...at("ls-files", "--others", "--exclude-standard")];
  return outputs(affected(files, dependencies(root)), "pull_request").packages;
}

function main() {
  if (process.argv[2] === "local") return console.log(local(git("rev-parse", "--show-toplevel")));
  const mac = process.argv[2] === "mac";
  const { GITHUB_EVENT_NAME: event, PR_NUMBER: pr } = process.env;
  let result = ALL;
  let full = event !== "pull_request";
  try {
    const deps = dependencies(".");
    if (event === "pull_request") {
      // Read now, not from the event: "Re-run all jobs" then sees a label added since.
      full = api(`pulls/${pr}`).labels.some((l) => l.name === "full-ci");
      // HEAD is the merge of the pull request into its base.
      if (!full) result = affected(diff("HEAD^1"), deps);
    } else if (event === "push") {
      result = mac ? sinceMacPass(deps) : sinceLastPass(deps);
    }
  } catch (error) {
    full = true;
    console.error(`::warning title=Full run::What changed is not known: ${error.message}`);
  }
  const out = outputs(result, event, full);
  console.log(Object.entries(out).map(([k, v]) => `${k}=${v}`).join("\n"));
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) main();
