// Whether to ask GitHub once more for a Mac, after it had none for the macOS files of a test build
// (docs/RELEASING.md "macOS"). Plain Node, no packages.
//   node macos-again.mjs VERSION
// Only for the newest test build, and only while it is out and has no macOS file: Macs are few.
import { appendFileSync } from "node:fs";

const [version] = process.argv.slice(2);
const { GITHUB_API_URL: api, GITHUB_REPOSITORY: repo, GITHUB_TOKEN: token } = process.env;
// [X, Y, Z, N] of a test build's tag; nothing for any other tag.
const parse = (tag) => /^v(\d+)\.(\d+)\.(\d+)-dev\.(\d+)$/.exec(tag)?.slice(1).map(Number);
const newer = (a, b) => (a.map((n, i) => n - b[i]).find((d) => d) ?? 0) > 0;

const tag = `v${version}`;
const ours = parse(tag);
if (!ours) throw new Error(`not a test build: ${version}`);
if (!api || !repo || !token) throw new Error("only for the release workflow");

async function why() {
  const response = await fetch(`${api}/repos/${repo}/releases?per_page=100`, {
    headers: { accept: "application/vnd.github+json", authorization: `Bearer ${token}`, "x-github-api-version": "2022-11-28" },
  });
  if (!response.ok) throw new Error(`${response.status}`);
  const out = (await response.json()).filter((r) => !r.draft && r.prerelease && parse(r.tag_name));
  const release = out.find((r) => r.tag_name === tag);
  const next = out.find((r) => newer(parse(r.tag_name), ours));
  if (next) return `${next.tag_name} is out`;
  if (!release) return `${tag} is not out`;
  if (release.assets.some((a) => a.name.startsWith(`bunshn-${version}-macos-`))) return `${tag} has macOS files`;
}

let stop;
try {
  stop = await why();
} catch (e) {
  // No answer is no reason to leave the release without files: add-macos.mjs checks it again.
  console.log(`::warning::GitHub did not list the releases (${e.message})`);
}
console.log(stop ? `::notice::No further try for a Mac: ${stop}` : `asking for a Mac for ${tag} again`);
if (process.env.GITHUB_OUTPUT) appendFileSync(process.env.GITHUB_OUTPUT, `again=${!stop}\n`);
