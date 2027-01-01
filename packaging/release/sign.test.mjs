// With a throwaway key. Needs ssh-keygen.
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { createPublicKey, verify } from "node:crypto";
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const script = fileURLToPath(new URL("sign.mjs", import.meta.url));

test("macOS has a list of its own, with its files only", (t) => {
  const dir = mkdtempSync(join(tmpdir(), "bunshn-sign-"));
  t.after(() => rmSync(dir, { recursive: true }));
  const at = (f) => join(dir, f);
  const node = (args, env) => spawnSync(process.execPath, [script, ...args], { cwd: dir, encoding: "utf8", env: { ...process.env, ...env } });
  writeFileSync(at("keys"), node(["new-key", at("key")]).stdout);
  const signing = { UPDATE_KEY: readFileSync(at("key"), "utf8"), UPDATE_KEYS: at("keys") };
  const v = "1.0.0-dev.1";
  writeFileSync(at(`bunshn-${v}-windows-x86_64.zip`), "a package");
  assert.notEqual(node([v, "macos"], signing).status, 0, "no files for macOS");
  assert.notEqual(node([v, "linux"], signing).status, 0);
  writeFileSync(at(`bunshn-${v}-macos-aarch64.zip`), "an app");
  // Again: the list does not name itself or its signature.
  for (let i = 0; i < 2; i++) assert.equal(node([v, "macos"], signing).status, 0);
  const files = readdirSync(dir).filter((f) => f.includes("update.txt")).sort();
  assert.deepEqual(files, [`bunshn-${v}-macos-update.txt`, `bunshn-${v}-macos-update.txt.sig`]);
  const list = readFileSync(at(files[0]), "utf8");
  assert.match(list, /^[0-9a-f]{128}\nbunshn 1\.0\.0-dev\.1\nprotocol \d+\n[0-9a-f]{64} 6 bunshn-1\.0\.0-dev\.1-macos-aarch64\.zip\n$/);
});

test("a release's list is signed for the updater and for ssh-keygen", (t) => {
  const dir = mkdtempSync(join(tmpdir(), "bunshn-sign-"));
  t.after(() => rmSync(dir, { recursive: true }));
  const at = (f) => join(dir, f);
  const node = (args, env) => execFileSync(process.execPath, [script, ...args], { cwd: dir, encoding: "utf8", env: { ...process.env, ...env } });
  const hex = node(["new-key", at("key")]).trim();
  writeFileSync(at("keys"), `${hex}\n`);
  writeFileSync(at("bunshn-1.0.0-test.zip"), "a package");
  const signing = { UPDATE_KEY: readFileSync(at("key"), "utf8"), UPDATE_KEYS: at("keys") };
  node(["1.0.0"], signing);
  // Again: the list does not name itself or its signature.
  node(["1.0.0"], signing);

  const list = readFileSync(at("bunshn-1.0.0-update.txt"));
  const cut = list.indexOf("\n");
  const body = list.subarray(cut + 1);
  assert.match(body.toString(), /^bunshn 1\.0\.0\nprotocol \d+\n[0-9a-f]{64} 9 bunshn-1\.0\.0-test\.zip\n$/);
  const jwk = { kty: "OKP", crv: "Ed25519", x: Buffer.from(hex, "hex").toString("base64url") };
  assert.ok(verify(null, body, createPublicKey({ key: jwk, format: "jwk" }), Buffer.from(list.subarray(0, cut).toString(), "hex")));

  // The public key as OpenSSH writes it.
  const ssh = Buffer.concat([Buffer.from("0000000b7373682d6564323535313900000020", "hex"), Buffer.from(hex, "hex")]).toString("base64");
  writeFileSync(at("signers"), `bunshn namespaces="bunshn-update" ssh-ed25519 ${ssh}\n`);
  const check = (input, namespace = "bunshn-update") =>
    spawnSync("ssh-keygen", ["-Y", "verify", "-f", "signers", "-I", "bunshn", "-n", namespace, "-s", "bunshn-1.0.0-update.txt.sig"], { cwd: dir, input, encoding: "utf8" });
  const good = check(list);
  assert.equal(good.status, 0, good.stderr);
  assert.notEqual(check(Buffer.concat([list, Buffer.from("\n")])).status, 0);
  assert.notEqual(check(list, "file").status, 0);
});
