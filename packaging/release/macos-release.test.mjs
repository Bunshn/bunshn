// Against a web server on this computer in place of GitHub, with a throwaway key.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createHash, generateKeyPairSync, sign } from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const script = fileURLToPath(new URL("macos-release.mjs", import.meta.url));
const version = "1.2.3-dev.4";
const commit = "a".repeat(40);
const linux = `bunshn-${version}-linux-x86_64.tar.gz`;
const list = `bunshn-${version}-update.txt`;
const ours = generateKeyPairSync("ed25519");

function signed({ of = version, key = ours.privateKey, data = "linux" } = {}) {
  const body = `bunshn ${of}\nprotocol 9\n${createHash("sha256").update(data).digest("hex")} ${data.length} ${linux}\n`;
  return `${sign(null, Buffer.from(body), key).toString("hex")}\n${body}`;
}

async function run(t, { v = version, ref = "refs/heads/dev", release = {}, files = {}, object = {} } = {}) {
  const dir = mkdtempSync(join(tmpdir(), "bunshn-macos-release-"));
  const all = { [list]: signed(), [linux]: "linux", ...files };
  const server = createServer((request, answer) => {
    const send = (status, json) => answer.writeHead(status).end(JSON.stringify(json));
    if (request.method !== "GET") return send(500, {});
    if (request.url === `/repos/o/r/releases/tags/v${v}` && release)
      return send(200, { tag_name: `v${v}`, draft: false, prerelease: true, assets: Object.keys(all).filter((n) => all[n] !== null).map((name) => ({ name, url: `${base}/asset/${name}` })), ...release });
    if (request.url === `/repos/o/r/git/ref/tags/v${v}`) return send(200, { object: { type: "commit", sha: commit, ...object } });
    const name = request.url.replace("/asset/", "");
    if (request.headers.accept === "application/octet-stream" && all[name]) return answer.end(all[name]);
    send(404, { message: "Not Found" });
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  const base = `http://127.0.0.1:${server.address().port}`;
  t.after(() => (server.close(), rmSync(dir, { recursive: true })));
  const output = join(dir, "output");
  writeFileSync(output, "");
  writeFileSync(join(dir, "keys"), `# ours\n${Buffer.from(ours.publicKey.export({ format: "jwk" }).x, "base64url").toString("hex")}\n`);
  const env = { ...process.env, GITHUB_API_URL: base, GITHUB_REPOSITORY: "o/r", GITHUB_REF: ref, GITHUB_TOKEN: "t0ken", GITHUB_OUTPUT: output, UPDATE_KEYS: join(dir, "keys") };
  const child = spawn(process.execPath, [script, v, join(dir, "out")], { env });
  let out = "";
  for (const s of [child.stdout, child.stderr]) s.on("data", (d) => (out += d));
  const code = await new Promise((done) => child.on("close", done));
  return { code, out, output: readFileSync(output, "utf8"), kept: existsSync(join(dir, "out", linux)) };
}

test("a published test build gives its commit and the Linux file to prove it with", async (t) => {
  const { code, out, output, kept } = await run(t);
  assert.equal(code, 0, out);
  assert.equal(output, `version=${version}\ncommit=${commit}\nfile=${linux}\n`);
  assert.ok(kept);
});

const refused = {
  "of the stable line": [/not a test build/, { v: "1.2.3" }],
  "with more than a version in its name": [/not a test build/, { v: `${version}\nx=y` }],
  "asked for from another branch": [/from dev only/, { ref: "refs/heads/feat/x" }],
  "that is not out": [/404/, { release: null }],
  "that is a draft": [/not a published test build/, { release: { draft: true } }],
  "that is no test build": [/not a published test build/, { release: { prerelease: false } }],
  "that has a macOS file": [/has macOS files already/, { files: { [`bunshn-${version}-macos-aarch64.zip`]: "x" } }],
  "without a list": [/has no bunshn-.*-update\.txt/, { files: { [list]: null } }],
  "with an unsigned list": [/not signed by us/, { files: { [list]: signed().replace(/^.{128}/, "0".repeat(128)) } }],
  "signed with another key": [/not signed by us/, { files: { [list]: signed({ key: generateKeyPairSync("ed25519").privateKey }) } }],
  "with the list of an older version": [/of another version: bunshn 1\.2\.3-dev\.3/, { files: { [list]: signed({ of: "1.2.3-dev.3" }) } }],
  "with another Linux file": [/is not the file in the list/, { files: { [linux]: "other" } }],
  "whose tag is not on a commit": [/not on a commit/, { object: { type: "tag" } }],
};
for (const [what, [why, how]] of Object.entries(refused))
  test(`a release ${what} gets no macOS build`, async (t) => {
    const { code, out, output, kept } = await run(t, how);
    assert.notEqual(code, 0, out);
    assert.match(out, why);
    assert.deepEqual([output, kept], ["", false]);
  });
