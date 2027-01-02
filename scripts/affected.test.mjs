//   node --test scripts/affected.test.mjs
import assert from "node:assert/strict";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { affected, dependencies, named, outputs, ranWindows } from "./affected.mjs";

const deps = dependencies(fileURLToPath(new URL("..", import.meta.url)));
const crates = (...n) => n.map((c) => `bunshn-${c}`).sort();

test("a change runs its crate and what depends on it", () => {
  const cases = [
    ["crates/bunshn-desktop/src/main.rs", crates("desktop"), false],
    ["crates/bunshn-server/tests/fixtures/codex/handshake.json", crates("server"), false],
    ["crates/bunshn-protocol/src/lib.rs", crates("changelog", "client", "desktop", "protocol", "server", "update"), true],
    ["crates/bunshn-changelog/src/lib.rs", crates("changelog", "desktop"), true],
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
  const text = ["docs/design/a.html", "README.md", "AGENTS.md", "SPEC.md", ".agents/providers/codex.md", "crates/bunshn-desktop/AGENTS.md", "crates/bunshn-desktop/CLAUDE.md", "mobile/AGENTS.md"];
  assert.deepEqual(affected(text, deps), none);
  for (const file of ["scripts/install.sh", "packaging/windows/bunshn.nsi"]) {
    assert.deepEqual(affected([file], deps), { ...none, install: true }, file);
  }
});

test("the icons also run the installers' tests", () => {
  assert.equal(affected(["crates/bunshn-desktop/assets/icon/bunshn.ico"], deps).install, true);
});

test("a dependency counts however it is written", () => {
  const toml = `name = "bunshn-self"
bunshn-a = { path = "../bunshn-a" }
bunshn-b.workspace = true
bunshn-c = { path = '../bunshn-c' }
other = { package = "bunshn-d" }
[target.'cfg(windows)'.dependencies.bunshn-e]`;
  assert.deepEqual(named(toml), ["a", "b", "c", "d", "e"].map((c) => `bunshn-${c}`));
});

test("what decides the build, and what is not known, runs everything", () => {
  for (const file of ["Cargo.lock", "Cargo.toml", "rust-toolchain.toml", ".github/workflows/ci.yml",
    "vendor/dirs/src/lib.rs", ".cargo/config.toml", "scripts/linux-deps.sh", "crates/bunshn-gone/src/lib.rs",
    "crates/bunshn-desktop/Cargo.toml", "scripts/affected.mjs", "new-file"]) {
    assert.equal(affected(["docs/a.md", file], deps), "all", file);
  }
});

test("the jobs that follow", () => {
  const of = (files, event = "pull_request") => outputs(affected(files, deps), event);
  const parts = (o) => JSON.parse(o.tests).include.map((j) => j.part);
  const push = (files) => of(files, "push");
  assert.equal(of(["README.md"]).packages, "none");
  assert.equal(of(["crates/bunshn-desktop/src/main.rs"]).packages, "-p bunshn-desktop");
  assert.deepEqual(parts(push(["crates/bunshn-desktop/src/main.rs"])), ["all", "all"]);
  assert.deepEqual(parts(push(["crates/bunshn-server/src/lib.rs"])), ["unit", "integration", "all"]);
  assert.equal(of(["Cargo.lock"]).packages, "--workspace");
  assert.equal(of(["Cargo.lock"]).mobile, "true");
  assert.equal(of(["Cargo.lock"], "push").mobile, "false");
});

test("a pull request runs no Windows job unless it asks for everything", () => {
  for (const files of [["crates/bunshn-server/src/lib.rs"], ["Cargo.lock"]]) {
    const o = outputs(affected(files, deps), "pull_request");
    assert.deepEqual(JSON.parse(o.tests).include.map((j) => j.os), ["ubuntu-22.04"]);
    assert.equal(o.systems, '["ubuntu-22.04"]');
  }
  for (const o of [outputs("all", "pull_request", true), outputs("all", "push"), outputs("all", "schedule")]) {
    assert.deepEqual(JSON.parse(o.tests).include.map((j) => j.part), ["unit", "integration", "all"]);
    assert.equal(o.systems, '["windows-latest","ubuntu-22.04"]');
  }
});

test("a pull request run stands for a push only if its Windows tests passed", () => {
  const job = (name, conclusion = "success") => ({ name, conclusion });
  const unit = job("test (windows-latest, unit, --lib --bins --examples)");
  const integration = job('test (windows-latest, integration, --test "*")');
  const linux = job("test (ubuntu-22.04, all, )");
  assert.equal(ranWindows([unit, integration, linux]), true);
  assert.equal(ranWindows([linux]), false);
  assert.equal(ranWindows([unit, linux]), false);
  assert.equal(ranWindows([unit, { ...integration, conclusion: "skipped" }]), false);
});
