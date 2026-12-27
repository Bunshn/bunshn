// Finds the commit that a published test build was made of, before macOS files are built for it
// (docs/RELEASING.md "macOS"). Plain Node, no packages.
//   node macos-release.mjs VERSION FOLDER
// The version is typed in or passed on, and whoever may write to the repository can make a tag and a
// release of any name. So neither is believed: the release must have its list for Windows and Linux,
// signed for this version. The Linux file that the list names goes into FOLDER. The workflow then asks
// for the proof that it was built of this commit, from dev.
import { createHash, createPublicKey, verify } from "node:crypto";
import { appendFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const [version, folder] = process.argv.slice(2);
const { GITHUB_API_URL: api, GITHUB_REPOSITORY: repo, GITHUB_REF: ref, GITHUB_TOKEN: token } = process.env;
if (!/^\d+\.\d+\.\d+-dev\.\d+$/.test(version)) throw new Error(`not a test build: ${version}`);
if (!api || !repo || !token) throw new Error("only for the release workflow");
if (ref !== "refs/heads/dev") throw new Error(`macOS files are made from dev only, not from ${ref}`);

const tag = `v${version}`;
async function get(url, accept = "application/vnd.github+json") {
  const response = await fetch(url, { headers: { accept, authorization: `Bearer ${token}`, "x-github-api-version": "2022-11-28" } });
  if (!response.ok) throw new Error(`${url}: ${response.status} ${(await response.text()).slice(0, 500)}`);
  return response;
}

// By its tag GitHub gives only what is published, never a draft.
const release = await (await get(`${api}/repos/${repo}/releases/tags/${tag}`)).json();
if (release.tag_name !== tag || release.draft || !release.prerelease) throw new Error(`${tag} is not a published test build`);
// A second build would differ from the first, and nothing published is replaced.
const there = release.assets.filter((a) => a.name.startsWith(`bunshn-${version}-macos-`)).map((a) => a.name);
if (there.length) throw new Error(`${tag} has macOS files already: ${there.join(", ")} (docs/RELEASING.md "macOS")`);

async function file(name) {
  const asset = release.assets.find((a) => a.name === name);
  if (!asset) throw new Error(`${tag} has no ${name}`);
  return Buffer.from(await (await get(asset.url, "application/octet-stream")).arrayBuffer());
}

const [, signature, body] = /^([0-9a-f]{128})\n([^]*)$/.exec((await file(`bunshn-${version}-update.txt`)).toString()) ?? [];
const keys = readFileSync(process.env.UPDATE_KEYS ?? new URL("../../crates/bunshn-update/update-keys.txt", import.meta.url), "utf8")
  .split("\n")
  .map((l) => l.trim())
  .filter((l) => l && !l.startsWith("#"))
  .map((l) => createPublicKey({ key: { kty: "OKP", crv: "Ed25519", x: Buffer.from(l, "hex").toString("base64url") }, format: "jwk" }));
if (!body || !keys.some((key) => verify(null, Buffer.from(body), key, Buffer.from(signature, "hex")))) throw new Error(`the list of ${tag} is not signed by us`);
const lines = body.split("\n");
if (lines[0] !== `bunshn ${version}`) throw new Error(`the list of ${tag} is of another version: ${lines[0]}`);

const linux = `bunshn-${version}-linux-x86_64.tar.gz`;
const data = await file(linux);
if (!lines.includes(`${createHash("sha256").update(data).digest("hex")} ${data.length} ${linux}`)) throw new Error(`${linux} is not the file in the list of ${tag}`);

const { object } = await (await get(`${api}/repos/${repo}/git/ref/tags/${tag}`)).json();
if (object.type !== "commit" || !/^[0-9a-f]{40}$/.test(object.sha)) throw new Error(`the tag ${tag} is not on a commit`);
mkdirSync(folder, { recursive: true });
writeFileSync(join(folder, linux), data);
console.log(`${tag} is of ${object.sha}`);
if (process.env.GITHUB_OUTPUT) appendFileSync(process.env.GITHUB_OUTPUT, `version=${version}\ncommit=${object.sha}\nfile=${linux}\n`);
