// Fails if the wire changed for versions already released while PROTOCOL_VERSION did not.
// For each product, every line of golden.txt at its last tag must still be there, or be the start
// of the new one (something appended).
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { fileAt, protocolAt, TAG } from "./products.mjs";

const GOLDEN = "crates/bunshn-protocol/tests/golden.txt";

/** golden.txt as label -> hex; the label is the text before the last space. */
const lines = (text) =>
  new Map(
    text.split(/\r?\n/).filter(Boolean).map((l) => [l.slice(0, l.lastIndexOf(" ")), l.slice(l.lastIndexOf(" ") + 1)]),
  );

export function broken(before, now) {
  const next = lines(now);
  return [...lines(before)].filter(([label, hex]) => !next.get(label)?.startsWith(hex)).map(([label]) => label);
}

function main() {
  const git = (...a) => execFileSync("git", a, { encoding: "utf8" });
  for (const [product, prefix] of Object.entries(TAG)) {
    const [tag] = git("tag", "--merged", "HEAD", "--list", `${prefix}[0-9]*`, "--sort=-creatordate").split("\n");
    if (!tag || !git("ls-tree", "--name-only", tag, "--", GOLDEN)) {
      console.log(`::warning::${product}: ${tag ? `${tag} has no golden.txt` : "no tag"}, protocol not checked`);
    } else if (protocolAt(tag) !== protocolAt("HEAD")) {
      console.log(`${product}: protocol ${protocolAt(tag)} at ${tag}, ${protocolAt("HEAD")} now`);
    } else {
      const labels = broken(fileAt(tag, GOLDEN), fileAt("HEAD", GOLDEN));
      if (labels.length) {
        console.log(`::error::${product}: not what ${tag} speaks, bump PROTOCOL_VERSION: ${labels.join(", ")}`);
        process.exitCode = 1;
      } else console.log(`${product}: compatible with ${tag}`);
    }
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url)) main();
