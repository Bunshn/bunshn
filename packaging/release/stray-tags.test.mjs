import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const script = fileURLToPath(new URL("stray-tags.mjs", import.meta.url));
const who = { GIT_AUTHOR_NAME: "t", GIT_AUTHOR_EMAIL: "t@t", GIT_COMMITTER_NAME: "t", GIT_COMMITTER_EMAIL: "t@t" };

test("a release tag off main's own commits stops versioning", (t) => {
  const cwd = mkdtempSync(join(tmpdir(), "stray-tags-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  const env = { ...process.env, ...who, GITHUB_ACTIONS: "" };
  const git = (...a) => execFileSync("git", ["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false", ...a], { cwd, env });
  const commit = (message) => git("commit", "--quiet", "--allow-empty", "-m", message);
  const publish = () => git("update-ref", "refs/remotes/origin/main", "main");
  const check = () => spawnSync(process.execPath, [script], { cwd, env, encoding: "utf8" });

  git("init", "--quiet", "--initial-branch=main");
  commit("one");
  git("switch", "--quiet", "-c", "dev");
  commit("two");
  git("tag", "mobile-v0.1.0"); // the one old release that is not on main
  git("tag", "v9.0.0-dev.1"); // test builds are tagged on dev
  git("switch", "--quiet", "main");
  git("merge", "--quiet", "--no-ff", "-m", "release", "dev");
  git("tag", "v0.5.0");
  publish();
  git("switch", "--quiet", "dev");
  git("merge", "--quiet", "--no-ff", "-m", "back", "main");
  assert.equal(check().status, 0);

  // On a commit of dev, also once main has merged it.
  commit("three");
  git("tag", "v9.0.0");
  for (const merged of [false, true]) {
    if (merged) {
      git("switch", "--quiet", "main");
      git("merge", "--quiet", "--no-ff", "-m", "next", "dev");
      publish();
    }
    const out = check();
    assert.equal(out.status, 1);
    assert.match(out.stdout, /never released: v9\.0\.0\. /);
  }
});

test("the release run checks it on both branches before it versions", () => {
  const workflow = readFileSync(new URL("../../.github/workflows/release.yml", import.meta.url), "utf8");
  const at = workflow.indexOf("node packaging/release/stray-tags.mjs");
  assert.ok(at > 0 && at < workflow.indexOf("semantic-release.js"));
  assert.match(workflow.slice(0, at), /\n      - run: $/);
});
