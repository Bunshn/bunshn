// Adds the macOS files to the release of this run, once that is out (docs/RELEASING.md "macOS").
// Plain Node, no packages: its token may write to releases.
//   node add-macos.mjs VERSION FOLDER
// It adds three files to v<VERSION> and changes nothing else: no other release, and no file that is
// there. A release that is not out is left alone. Run again, it adds what is missing.
import { createHash } from "node:crypto";
import { appendFileSync, readFileSync } from "node:fs";
import { join } from "node:path";

const [version, folder] = process.argv.slice(2);
const { GITHUB_API_URL: api, GITHUB_REPOSITORY: repo, GITHUB_SHA: commit, GITHUB_TOKEN: token } = process.env;
if (!/^\d+\.\d+\.\d+-dev\.\d+$/.test(version)) throw new Error(`not a test build: ${version}`);
if (!api || !repo || !commit || !token) throw new Error("only for the release workflow");

const tag = `v${version}`;
// The list comes last: with it the release counts as one for macOS.
const files = ["aarch64.zip", "update.txt.sig", "update.txt"].map((end) => {
  const name = `bunshn-${version}-macos-${end}`;
  const data = readFileSync(join(folder, name));
  return { name, data, digest: `sha256:${createHash("sha256").update(data).digest("hex")}` };
});

const ask = (url, options = {}) =>
  fetch(url, {
    ...options,
    headers: { accept: "application/vnd.github+json", authorization: `Bearer ${token}`, "x-github-api-version": "2022-11-28", ...options.headers },
  });
async function answer(response, what) {
  if (!response.ok) throw new Error(`${what}: ${response.status} ${(await response.text()).slice(0, 500)}`);
  return response.json();
}

// By its tag GitHub gives only what is published, never a draft.
const found = await ask(`${api}/repos/${repo}/releases/tags/${tag}`);
if (found.status === 404) {
  console.log(`::notice::${tag} is not out, so there is nothing to add the macOS files to`);
  process.exit();
}
const release = await answer(found, tag);
const { object } = await answer(await ask(`${api}/repos/${repo}/git/ref/tags/${tag}`), `the tag ${tag}`);
if (release.tag_name !== tag || release.draft || !release.prerelease) throw new Error(`${tag} is not a published test build`);
if (object.sha !== commit) throw new Error(`${tag} is of ${object.sha}, and these files are of ${commit}`);

const missing = files.filter(({ name, digest }) => {
  const there = release.assets.find((a) => a.name === name);
  if (there && there.digest !== digest) throw new Error(`${tag} has another ${name}; if it is a half upload, delete it there and run this job again`);
  return !there;
});
for (const { name, data, digest } of missing) {
  const url = `${release.upload_url.replace(/\{.*$/, "")}?name=${name}`;
  const added = await answer(await ask(url, { method: "POST", body: data, headers: { "content-type": "application/octet-stream" } }), name);
  if (added.name !== name || added.digest !== digest) throw new Error(`GitHub has another ${name} than was sent`);
  console.log(`added ${name}`);
}
if (process.env.GITHUB_OUTPUT) appendFileSync(process.env.GITHUB_OUTPUT, "added=true\n");
