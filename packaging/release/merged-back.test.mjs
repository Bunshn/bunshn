import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";

const script = fileURLToPath(new URL("merged-back.mjs", import.meta.url));
const who = { GIT_AUTHOR_NAME: "t", GIT_AUTHOR_EMAIL: "t@t", GIT_COMMITTER_NAME: "t", GIT_COMMITTER_EMAIL: "t@t" };

test("dev is stopped until a release of either product is merged back", (t) => {
  const cwd = mkdtempSync(join(tmpdir(), "merged-back-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  const env = { ...process.env, ...who, GITHUB_ACTIONS: "" };
  const git = (...a) => execFileSync("git", ["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false", ...a], { cwd, env });
  const commit = (message) => git("commit", "--quiet", "--allow-empty", "-m", message);
  const check = () => spawnSync(process.execPath, [script], { cwd, env, encoding: "utf8" });

  // What a fetch leaves of main.
  const publish = () => git("update-ref", "refs/remotes/origin/main", "main");

  git("init", "--quiet", "--initial-branch=main");
  commit("one");
  git("tag", "v0.9.0");
  git("tag", "mobile-v0.1.0");
  git("switch", "--quiet", "-c", "dev");
  commit("two");
  git("tag", "v0.11.0-dev.1"); // a test build is no release
  publish();
  assert.equal(check().status, 0);
  // Tags that a writer makes elsewhere do not block: on a dev commit, and on one of no branch.
  git("tag", "v9.0.0");
  git("switch", "--quiet", "-c", "stray", "main");
  commit("stray");
  git("tag", "v9.0.1");
  git("switch", "--quiet", "dev");
  assert.equal(check().status, 0);

  for (const tag of ["v0.10.0", "mobile-v0.2.0"]) {
    git("switch", "--quiet", "main");
    commit(tag);
    git("tag", tag);
    publish();
    git("switch", "--quiet", "dev");
    // Nor do they hide a release that is missing.
    assert.equal(check().status, 1);
    // Importing checks nothing.
    const load = `await import(${JSON.stringify(pathToFileURL(script).href)})`;
    const imported = spawnSync(process.execPath, ["--input-type=module", "-e", load], { cwd, env, encoding: "utf8" });
    assert.deepEqual([imported.status, imported.stdout, imported.stderr], [0, "", ""]);
    const out = check();
    assert.equal(out.status, 1);
    assert.match(out.stdout, new RegExp(`merged back: ${tag}\\. Run: git fetch .* origin/main && git push origin HEAD:dev`));
    git("merge", "--quiet", "--no-ff", "-m", "back", "main");
    assert.equal(check().status, 0);
  }
});

test("the release run of dev and the local check both run it, the run before it versions", () => {
  const read = (path) => readFileSync(new URL(`../../${path}`, import.meta.url), "utf8");
  const workflow = read(".github/workflows/release.yml");
  const at = workflow.indexOf("node packaging/release/merged-back.mjs");
  assert.ok(at > 0 && at < workflow.indexOf("semantic-release.js"));
  assert.match(workflow.slice(0, at), /if: github\.ref == 'refs\/heads\/dev'\s+run: $/);
  assert.match(read("scripts/check.ps1"), /node packaging\/release\/merged-back\.mjs/);
});
