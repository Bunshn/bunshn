// Fails when HEAD has a release tag that is not of a release: semantic-release counts from the
// highest tag it finds there, and whoever may write to the repository can make one, so `v9.0.0` on a
// dev commit would make the next version 9.x. Releases are tagged on main's own commits (its first
// parents). Run by release.yml before it versions. Needs the tags and origin/main. No npm packages.
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { TAG } from "./products.mjs";

// The phone app's first release, made before it moved into this repository.
const OLD = ["mobile-v0.1.0"];

const git = (...a) => execFileSync("git", a, { encoding: "utf8", maxBuffer: 1 << 26 }).split("\n").filter(Boolean);

function main() {
  const released = new Set(git("rev-list", "--first-parent", "origin/main"));
  const stray = Object.values(TAG)
    .flatMap((prefix) =>
      git("tag", "--merged", "HEAD", "--list", `${prefix}[0-9]*`).filter((t) =>
        /^\d+\.\d+\.\d+$/.test(t.slice(prefix.length)),
      ),
    )
    .filter((t) => !OLD.includes(t) && !released.has(git("rev-list", "-n1", t)[0]));
  if (stray.length) {
    const error = process.env.GITHUB_ACTIONS ? "::error::" : "";
    console.log(
      `${error}release tags that main never released: ${stray.join(", ")}. Nothing is versioned while they are there. An admin checks where they come from, then deletes each: git push --delete origin TAG`,
    );
    process.exitCode = 1;
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url)) main();
