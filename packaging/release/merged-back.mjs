// Fails when the latest release of a product is not in HEAD: main was released and not yet merged
// back into dev, so dev would go on numbering test builds of a version that is out
// (docs/RELEASING.md "The merge back into dev"). Run by release.yml on dev and by scripts/check.ps1.
// Needs the tags. No npm packages.
import { execFileSync } from "node:child_process";
import { TAG } from "./products.mjs";

export const FIX =
  'git fetch origin --tags && git switch --detach origin/dev && git merge --no-ff -m "chore: merge main into dev" origin/main && git push origin HEAD:dev';

const git = (...a) => execFileSync("git", a, { encoding: "utf8" });

// Releases only: a tag with `-dev.N` is a test build.
const latest = (prefix) =>
  git("tag", "--list", `${prefix}[0-9]*`, "--sort=-v:refname")
    .split("\n")
    .find((t) => /^\d+\.\d+\.\d+$/.test(t.slice(prefix.length)));

const inHead = (tag) => {
  try {
    git("merge-base", "--is-ancestor", tag, "HEAD");
    return true;
  } catch (e) {
    if (e.status === 1) return false;
    throw e;
  }
};

const missing = Object.values(TAG).map(latest).filter((t) => t && !inHead(t));
if (missing.length) {
  const error = process.env.GITHUB_ACTIONS ? "::error::" : "";
  console.log(`${error}released from main and not merged back: ${missing.join(", ")}. Run: ${FIX}`);
  process.exitCode = 1;
}
