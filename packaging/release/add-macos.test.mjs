// Against a web server on this computer in place of GitHub.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const script = fileURLToPath(new URL("add-macos.mjs", import.meta.url));
const version = "1.2.3-dev.4";
const namesOf = (v) => ["aarch64.zip", "update.txt.sig", "update.txt"].map((end) => `bunshn-${v}-macos-${end}`);
const names = namesOf(version);
const digest = (data) => `sha256:${createHash("sha256").update(data).digest("hex")}`;
const asset = (name, data = name) => ({ name, digest: digest(data) });

/** GitHub with this release (or none), and what a run of the script for version `v` sends to it. */
async function run(t, { release = {}, sha = "abc", v = version, store = digest, without } = {}) {
  const names = namesOf(v);
  const dir = mkdtempSync(join(tmpdir(), "bunshn-add-"));
  for (const name of names) if (name !== without) writeFileSync(join(dir, name), name);
  const sent = [];
  const server = createServer(async (request, answer) => {
    const url = new URL(request.url, "http://localhost");
    const parts = [];
    for await (const part of request) parts.push(part);
    const body = Buffer.concat(parts);
    const send = (status, json) => answer.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(json));
    assert.equal(request.headers.authorization, "Bearer t0ken");
    if (request.method !== "GET") sent.push(`${request.method} ${url.pathname}${url.search}`);
    if (request.method === "POST" && url.pathname === "/upload/7/assets") return send(201, { name: url.searchParams.get("name"), digest: store(body) });
    if (url.pathname === `/repos/o/r/git/ref/tags/v${v}`) return send(200, { object: { type: "commit", sha } });
    if (url.pathname === `/repos/o/r/releases/tags/v${v}` && release)
      return send(200, { tag_name: `v${v}`, draft: false, prerelease: true, assets: [asset(`bunshn-${version}-update.txt`)], upload_url: `${base}/upload/7/assets{?name,label}`, ...release });
    send(404, { message: "Not Found" });
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  const base = `http://127.0.0.1:${server.address().port}`;
  t.after(() => (server.close(), rmSync(dir, { recursive: true })));
  const output = join(dir, "output");
  writeFileSync(output, "");
  const env = { ...process.env, GITHUB_API_URL: base, GITHUB_REPOSITORY: "o/r", COMMIT: "abc", GITHUB_SHA: "newer", GITHUB_TOKEN: "t0ken", GITHUB_OUTPUT: output };
  const child = spawn(process.execPath, [script, v, dir], { env });
  let out = "";
  for (const s of [child.stdout, child.stderr]) s.on("data", (d) => (out += d));
  const code = await new Promise((done) => child.on("close", done));
  return { code, out, sent, added: readFileSync(output, "utf8") };
}
const uploads = (list) => list.map((name) => `POST /upload/7/assets?name=${name}`);

test("the files are added to the release of their commit, the list last", async (t) => {
  const { code, out, sent, added } = await run(t);
  assert.equal(code, 0, out);
  assert.deepEqual(sent, uploads(names));
  assert.equal(added, "added=true\n");
});

test("a second run adds only what is missing", async (t) => {
  const { code, sent, added } = await run(t, { release: { assets: [asset(names[0])] } });
  assert.deepEqual([code, sent, added], [0, uploads(names.slice(1)), "added=true\n"]);
  const again = await run(t, { release: { assets: names.map((n) => asset(n)) } });
  assert.deepEqual([again.code, again.sent, again.added], [0, [], "added=true\n"]);
});

test("nothing is done for a release that is not out", async (t) => {
  const { code, out, sent, added } = await run(t, { release: null });
  assert.deepEqual([code, sent, added], [0, [], ""]);
  assert.match(out, /::notice::v1\.2\.3-dev\.4 is not out/);
});

const refused = {
  "of another commit": [/is of def, and these files are of abc/, { sha: "def" }],
  "that is a draft": [/is not a published test build/, { release: { draft: true } }],
  "that is no test build": [/is not a published test build/, { release: { prerelease: false } }],
  "with another tag": [/is not a published test build/, { release: { tag_name: "v1.2.3-dev.3" } }],
  "that has another file of that name": [/has another bunshn-1\.2\.3-dev\.4-macos-update\.txt;/, { release: { assets: [asset(names[2], "other")] } }],
  "without all files at hand": [/ENOENT.*macos-update\.txt/, { without: names[2] }],
  // Their files are there, so only the version is wrong.
  "of the stable line": [/not a test build: 1\.2\.3/, { v: "1.2.3" }],
  "of the phone app": [/not a test build: mobile-v/, { v: "mobile-v1.2.3-dev.4" }],
};
for (const [what, [why, how]] of Object.entries(refused))
  test(`a release ${what} is not touched`, async (t) => {
    const { code, out, sent, added } = await run(t, how);
    assert.notEqual(code, 0, out);
    assert.match(out, why);
    assert.deepEqual([sent, added], [[], ""]);
  });

test("a file that GitHub did not get whole stops it before the list", async (t) => {
  const { code, out, sent, added } = await run(t, { store: () => digest("half") });
  assert.notEqual(code, 0);
  assert.match(out, /GitHub has another .* than was sent/);
  assert.deepEqual([sent, added], [uploads(names.slice(0, 1)), ""]);
});
