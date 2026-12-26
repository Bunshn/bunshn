// Prepares the pull request that makes a stable release, dev -> main, with draft notes for both
// products in its text (docs/RELEASING.md "Steps"). It opens or updates it and never merges it.
//   node packaging/release/stable-pr.mjs [--print]
// The notes are worked out from git alone: semantic-release must not run outside its workflow. The
// ones on the release pages are made when it publishes. No npm packages; needs gh.
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { FIX } from "./merged-back.mjs";
import { bump, filesOf, hidden, products, protocolAt, SCOPE, TAG } from "./products.mjs";

const REPO = "Bunshn/bunshn";
const NAME = { desktop: "Desktop and server", mobile: "Phone app" };
const git = (...a) => execFileSync("git", a, { encoding: "utf8", maxBuffer: 1 << 26 });
const gh = (input, ...a) => execFileSync("gh", [...a, "-R", REPO], { encoding: "utf8", input }).trim();

const commits = (range) =>
  git("log", "--no-merges", "--format=%H%x00%B%x01", range)
    .split("\x01")
    .map((c) => c.trim().split("\0"))
    .filter(([hash]) => hash);

function draft(product) {
  const prefix = TAG[product];
  const stable = new RegExp(`^${prefix}\\d+\\.\\d+\\.\\d+$`);
  const last = git("tag", "--merged", "origin/dev", "--sort=-v:refname", "--list", `${prefix}[0-9]*`)
    .split("\n")
    .find((t) => stable.test(t));
  if (!last) throw new Error(`no release of the ${product} yet to count from`);

  const lines = { Breaking: [], Features: [], Fixes: [] };
  let type = null;
  for (const [hash, message] of commits(`${last}..origin/dev`)) {
    if (!products(message, filesOf(hash)).includes(product)) continue;
    const [first] = message.replace(SCOPE, "$1$3").split("\n");
    const [, kind, scope, bang, text] = /^(\w+)(?:\(([^)]*)\))?(!?): (.*)$/.exec(first) ?? [];
    const breaking = bang === "!" || /^BREAKING[ -]CHANGE:/m.test(message);
    const list = breaking ? "Breaking" : { feat: "Features", fix: "Fixes", perf: "Fixes", revert: "Fixes" }[kind];
    if (!list) continue;
    // While 0.x a breaking change is a minor release (config.mjs).
    if (list !== "Fixes") type = "minor";
    else type ??= "patch";
    if (hidden[product].some((h) => hash.startsWith(h))) continue;
    // No mention reaches anyone from a pull request's text.
    const note = `${scope ? `**${scope}:** ` : ""}${text}`.replaceAll("@", "@\u200b");
    lines[list].push(`- ${note} (${hash.slice(0, 7)})`);
  }
  type = bump(type, protocolAt(last), protocolAt("origin/dev"));
  if (!type) return { text: `## ${NAME[product]}: no release\n\nNothing since ${last} makes one.` };

  const [a, b, c] = last.slice(prefix.length).split(".").map(Number);
  const version = type === "patch" ? `${a}.${b}.${c + 1}` : `${a}.${b + 1}.0`;
  const sections = Object.entries(lines)
    .filter(([, l]) => l.length)
    .map(([title, l]) => `### ${title}\n\n${l.join("\n")}`);
  return { version, text: [`## ${NAME[product]} ${version} (since ${last})`, ...sections].join("\n\n") };
}

/**
 * The pull request of this repository's own dev among those gh lists for `--head dev`, which also
 * matches the dev of every fork: a stranger's would get these notes, and its code would ship.
 */
export const ownPr = (list) =>
  list.find((p) => p.isCrossRepository === false && p.headRepositoryOwner?.login === REPO.split("/")[0]);

const openPr = () =>
  ownPr(
    JSON.parse(
      gh("", "pr", "list", "--base", "main", "--head", "dev", "--limit", "200", "--json",
        "number,url,headRefOid,isCrossRepository,headRepositoryOwner"),
    ),
  );

function main() {
  git("fetch", "--quiet", "--tags", "origin", "main", "dev");
  const drafts = { desktop: draft("desktop"), mobile: draft("mobile") };
  const releases = Object.entries(drafts)
    .filter(([, d]) => d.version)
    .map(([product, d]) => `${NAME[product].toLowerCase()} ${d.version}`);
  if (!releases.length) {
    console.log("Nothing on dev makes a release.");
    process.exit(0);
  }
  const title = `chore: release ${releases.join(", ")}`;
  let body = [
    `**Merging this publishes to everyone, at once.** Use **Create a merge commit**, never squash or rebase. Try the newest test builds first. These notes are a draft of dev at ${git("rev-parse", "--short", "origin/dev").trim()}.`,
    `Once the release is out, merge it back into dev, or dev stops building: \`${FIX}\``,
    drafts.desktop.text,
    drafts.mobile.text,
  ].join("\n\n");
  // GitHub's limit for the text of a pull request is 65536 characters.
  if (body.length > 60000) body = `${body.slice(0, 60000)}\n\n(cut short)`;

  if (process.argv.includes("--print")) {
    console.log(`${title}\n\n${body}`);
  } else {
    const open = openPr();
    if (open) gh(body, "pr", "edit", `${open.number}`, "--title", title, "--body-file", "-");
    else gh(body, "pr", "create", "--base", "main", "--head", "dev", "--title", title, "--body-file", "-");
    const pr = openPr();
    if (!pr) throw new Error("no pull request from this repository's dev is open");
    console.log(`${pr.url}\nhead ${pr.headRefOid}\nAfter the release, merge it back: ${FIX}`);
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url)) main();
