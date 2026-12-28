//   node --test scripts/affected.test.mjs
import assert from "node:assert/strict";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { affected, dependencies, outputs } from "./affected.mjs";

const deps = dependencies(fileURLToPath(new URL("..", import.meta.url)));
const crates = (...n) => n.map((c) => `bunshn-${c}`).sort();

test("a change runs its crate and what depends on it", () => {
  const cases = [
    ["crates/bunshn-desktop/src/main.rs", crates("desktop"), false],
    ["crates/bunshn-server/tests/fixtures/codex/handshake.json", crates("server"), false],
    ["crates/bunshn-protocol/src/lib.rs", crates("client", "desktop", "protocol", "server", "update"), true],
    ["crates/bunshn-client/src/lib.rs", crates("client", "desktop", "server"), true],
    ["crates/bunshn-update/src/lib.rs", crates("desktop", "server", "update"), false],
    ["crates/bunshn-dictate/src/lib.rs", crates("desktop", "dictate", "server"), false],
    ["crates/bunshn-speak/config.json", crates("server", "speak"), false],
    ["mobile/core/src/lib.rs", [], true],
  ];
  for (const [file, expected, mobile] of cases) {
    assert.deepEqual(affected([file], deps), { crates: expected, mobile, install: false }, file);
  }
});

test("text runs nothing, the installers only their own tests", () => {
  const none = { crates: [], mobile: false, install: false };
  const text = ["docs/design/a.html", "README.md", "CLAUDE.md", "crates/bunshn-desktop/CLAUDE.md", "mobile/CLAUDE.md"];
  assert.deepEqual(affected(text, deps), none);
  for (const file of ["scripts/install.sh", "packaging/windows/bunshn.nsi"]) {
    assert.deepEqual(affected([file], deps), { ...none, install: true }, file);
  }
});

test("what decides the build, and what is not known, runs everything", () => {
  for (const file of ["Cargo.lock", "Cargo.toml", "rust-toolchain.toml", ".github/workflows/ci.yml",
    "vendor/dirs/src/lib.rs", ".cargo/config.toml", "scripts/linux-deps.sh", "crates/bunshn-gone/src/lib.rs", "new-file"]) {
    assert.equal(affected(["docs/a.md", file], deps), "all", file);
  }
});

test("the jobs that follow", () => {
  const of = (files, event = "pull_request") => outputs(affected(files, deps), event);
  const parts = (o) => JSON.parse(o.tests).include.map((j) => j.part);
  assert.equal(of(["README.md"]).packages, "");
  assert.equal(of(["crates/bunshn-desktop/src/main.rs"]).packages, "-p bunshn-desktop");
  assert.deepEqual(parts(of(["crates/bunshn-desktop/src/main.rs"])), ["all", "all"]);
  assert.deepEqual(parts(of(["crates/bunshn-server/src/lib.rs"])), ["unit", "integration", "all"]);
  assert.equal(of(["Cargo.lock"]).packages, "--workspace");
  assert.equal(of(["Cargo.lock"]).mobile, "true");
  assert.equal(of(["Cargo.lock"], "push").mobile, "false");
});
