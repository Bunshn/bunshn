// Fails when a release of either product is not in HEAD: main was released and not yet merged
// back into dev, so dev would go on numbering test builds of a version that is out
// (docs/RELEASING.md "The merge back into dev"). Run by release.yml on dev and by scripts/check.ps1.
// Needs the tags. No npm packages.
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { TAG } from "./products.mjs";

export const FIX =
  'git fetch origin --tags && git switch --detach origin/dev && git merge --no-ff -m "chore: merge main into dev" origin/main && git push origin HEAD:dev';

const git = (...a) => execFileSync("git", a, { encoding: "utf8" });

// Releases only (a tag with `-dev.N` is a test build), and only those on main: whoever may write to
// the repository can tag any other commit.
const released = () =>
  Object.values(TAG).flatMap((prefix) =>
    git("tag", "--merged", "origin/main", "--list", `${prefix}[0-9]*`)
      .split("\n")
      .filter((t) => /^\d+\.\d+\.\d+$/.test(t.slice(prefix.length))),
  );

const inHead = (tag) => {
  try {
    git("merge-base", "--is-ancestor", tag, "HEAD");
    return true;
  } catch (e) {
    if (e.status === 1) return false;
    throw e;
  }
};

function main() {
  const missing = released().filter((t) => !inHead(t));
  if (missing.length) {
    const error = process.env.GITHUB_ACTIONS ? "::error::" : "";
    console.log(`${error}released from main and not merged back: ${missing.join(", ")}. Run: ${FIX}`);
    process.exitCode = 1;
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url)) main();
