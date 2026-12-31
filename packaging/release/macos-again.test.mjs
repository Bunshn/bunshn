// Against a web server on this computer in place of GitHub.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const script = fileURLToPath(new URL("macos-again.mjs", import.meta.url));
const version = "1.2.3-dev.10";
const release = (tag, more = {}) => ({ tag_name: tag, draft: false, prerelease: true, assets: [], ...more });
const own = release(`v${version}`, { assets: [{ name: `bunshn-${version}-linux-x86_64.tar.gz` }] });

async function run(t, { v = version, releases = [own], status = 200 } = {}) {
  const dir = mkdtempSync(join(tmpdir(), "bunshn-macos-again-"));
  const server = createServer((request, answer) => {
    const known = request.method === "GET" && request.url === "/repos/o/r/releases?per_page=100";
    answer.writeHead(known ? status : 500).end(JSON.stringify(releases));
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  t.after(() => (server.close(), rmSync(dir, { recursive: true })));
  const output = join(dir, "output");
  writeFileSync(output, "");
  const env = { ...process.env, GITHUB_API_URL: `http://127.0.0.1:${server.address().port}`, GITHUB_REPOSITORY: "o/r", GITHUB_TOKEN: "t0ken", GITHUB_OUTPUT: output };
  const child = spawn(process.execPath, [script, v], { env });
  let out = "";
  for (const s of [child.stdout, child.stderr]) s.on("data", (d) => (out += d));
  const code = await new Promise((done) => child.on("close", done));
  return { code, out, output: readFileSync(output, "utf8") };
}

const cases = {
  "the newest test build": [true, {}],
  "one beside older builds, the phone app, a stable release and a draft": [
    true,
    { releases: [release("v1.3.0-dev.1", { draft: true }), release("v2.0.0", { prerelease: false }), release("mobile-v9.0.0-dev.99"), own, release("v1.2.3-dev.9"), release("v1.1.9-dev.80")] },
  ],
  "one that GitHub gives no answer about": [true, { status: 503 }],
  "one with a newer build": [false, { releases: [release("v1.2.3-dev.11"), own] }],
  "one with a build of the next version": [false, { releases: [release("v1.3.0-dev.1"), own] }],
  "one that was taken back": [false, { releases: [{ ...own, draft: true }] }],
  "one that has a macOS file": [false, { releases: [{ ...own, assets: [{ name: `bunshn-${version}-macos-aarch64.zip` }] }] }],
};
for (const [what, [again, how]] of Object.entries(cases))
  test(`${what} ${again ? "gets another try" : "gets no further try"}`, async (t) => {
    const { code, out, output } = await run(t, how);
    assert.equal(code, 0, out);
    assert.equal(output, `again=${again}\n`, out);
  });

for (const v of ["1.2.3", `${version}\nagain=true`])
  test(`${JSON.stringify(v)} is not a test build`, async (t) => {
    const { code, out, output } = await run(t, { v });
    assert.notEqual(code, 0);
    assert.match(out, /not a test build/);
    assert.equal(output, "");
  });
