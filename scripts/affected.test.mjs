//   node --test scripts/affected.test.mjs
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { affected, dependencies, jobName, lastMacPass, local, named, outputs, ranWindows } from "./affected.mjs";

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

test("a local run sees commits, uncommitted changes and new files", () => {
  // A few KB, left for the system to clear.
  const root = mkdtempSync(join(tmpdir(), "bunshn-affected-"));
  const git = (...args) => execFileSync("git", ["-C", root, "-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", ...args]);
  const put = (file, text) => {
    mkdirSync(join(root, file, ".."), { recursive: true });
    writeFileSync(join(root, file), text);
  };
  for (const [name, uses] of [["a", ""], ["b", 'bunshn-a = { path = "../bunshn-a" }\n'], ["c", ""]]) {
    put(`crates/bunshn-${name}/Cargo.toml`, `[dependencies]\n${uses}`);
    put(`crates/bunshn-${name}/src/lib.rs`, "");
  }
  put("mobile/core/Cargo.toml", "");
  git("init", "-q", "-b", "dev");
  git("add", ".");
  git("commit", "-q", "-m", "base");
  git("switch", "-q", "-c", "work");
  const now = () => local(root, "dev");
  assert.equal(now(), "none");
  put("crates/bunshn-c/src/new.rs", "");
  assert.equal(now(), "-p bunshn-c");
  git("add", ".");
  git("commit", "-q", "-m", "c");
  assert.equal(now(), "-p bunshn-c");
  put("crates/bunshn-a/src/lib.rs", "// changed");
  assert.equal(now(), "-p bunshn-a -p bunshn-b -p bunshn-c");
  put("Cargo.lock", "");
  assert.equal(now(), "--workspace");
  assert.throws(() => local(root, "gone"));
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

const everything = ["unit 1/2", "unit 2/2", "integration 1/3", "integration 2/3", "integration 3/3", "all 1/2", "all 2/2"];

test("code only for the Mac chooses its crate, or everything", () => {
  const root = fileURLToPath(new URL("..", import.meta.url));
  // Without mobile/, whose core also builds for a Mac: macos.yml does not test it.
  const only = ["grep", "-lE", 'target_os *= *"(macos|ios)"|target_vendor *= *"apple"', "--", "*.rs", "*.toml", ":!mobile/"];
  const files = execFileSync("git", ["-C", root, ...only], { encoding: "utf8" }).split("\n").filter(Boolean);
  assert.ok(files.includes("crates/bunshn-desktop/src/mac.rs"), files.join("\n"));
  for (const f of files) {
    const crate = /^crates\/([^/]+)\/.*\.rs$/.exec(f)?.[1];
    const result = affected([f], deps);
    assert.ok(crate ? result.crates.includes(crate) : result === "all", f);
  }
  for (const f of ["macos", "weekly"]) assert.equal(affected([`.github/workflows/${f}.yml`], deps), "all");
});

test("on a Mac it counts from the last pass, and from none before a weekly run that did not pass there", () => {
  const runs = [["red", "05"], ["gone", "04"], ["new", "03"], ["old", "01"]].map(([head_sha, d]) => ({ head_sha, created_at: `2027-01-${d}T00:00:00Z` }));
  const weekly = (d, passed) => ({ updated_at: `2027-01-${d}T00:00:00Z`, passed });
  const ok = (run, job) => (job === "macos" ? run.head_sha !== "red" : job === "mac / macos" && run.passed);
  const from = (w) => lastMacPass(runs, w, ok, (sha) => sha !== "gone")?.head_sha;
  assert.equal(from(undefined), "new");
  assert.equal(from(weekly("02", false)), "new");
  assert.equal(from(weekly("04", true)), "new");
  assert.equal(from(weekly("04", false)), undefined);
});

test("the jobs that follow", () => {
  const of = (files, event = "pull_request") => outputs(affected(files, deps), event);
  const parts = (o) => JSON.parse(o.tests).include.map((j) => j.part);
  const push = (files) => of(files, "push");
  assert.equal(of(["README.md"]).packages, "none");
  assert.equal(of(["crates/bunshn-desktop/src/main.rs"]).packages, "-p bunshn-desktop");
  assert.deepEqual(parts(push(["crates/bunshn-desktop/src/main.rs"])), ["all", "all"]);
  assert.deepEqual(parts(push(["crates/bunshn-server/src/lib.rs"])), everything);
  assert.equal(of(["Cargo.lock"]).packages, "--workspace");
  assert.equal(of(["Cargo.lock"]).mobile, "true");
  assert.equal(of(["Cargo.lock"], "push").mobile, "false");
});

test("a pull request runs no Windows job unless it asks for everything", () => {
  for (const files of [["crates/bunshn-server/src/lib.rs"], ["Cargo.lock"]]) {
    const o = outputs(affected(files, deps), "pull_request");
    assert.deepEqual(JSON.parse(o.tests).include.map((j) => j.os), ["ubuntu-22.04", "ubuntu-22.04"]);
    assert.equal(o.systems, '["ubuntu-22.04"]');
  }
  for (const o of [outputs("all", "pull_request", true), outputs("all", "push"), outputs("all", "schedule")]) {
    assert.deepEqual(JSON.parse(o.tests).include.map((j) => j.part), everything);
    assert.equal(o.systems, '["windows-latest","ubuntu-22.04"]');
  }
});

test("the jobs of a system share out every test, each once", () => {
  for (const files of [["crates/bunshn-desktop/src/main.rs"], ["crates/bunshn-server/src/lib.rs"], ["Cargo.lock"]]) {
    const jobs = JSON.parse(outputs(affected(files, deps), "push").tests).include;
    const shares = new Map();
    for (const { os, args } of jobs) {
      const [, rest, n = "1", of = "1"] = /^(.*?) ?(?:--partition slice:(\d+)\/(\d+))?$/.exec(args);
      const key = `${os} ${rest}`.trim();
      shares.set(key, [...(shares.get(key) ?? []), `${n}/${of}`]);
    }
    // All parts of each share, and the shares are everything: all at once, or these two kinds.
    for (const [key, parts] of shares) assert.deepEqual(parts, parts.map((_, i) => `${i + 1}/${parts.length}`), key);
    const kinds = (os) => [...shares.keys()].filter((k) => k.startsWith(os)).map((k) => k.slice(os.length + 1));
    assert.deepEqual(kinds("ubuntu-22.04"), [""]);
    assert.deepEqual(kinds("windows-latest"), files[0].includes("desktop") ? [""] : ["--lib --bins --examples", '--test "*"']);
    // The doc tests, once on each system.
    assert.deepEqual(jobs.filter((j) => j.first).map((j) => j.os), ["windows-latest", "ubuntu-22.04"]);
    assert.equal(new Set(jobs.map(jobName)).size, jobs.length);
  }
});

test("a pull request run stands for a push only if its Windows tests passed", () => {
  const job = (name, conclusion = "success") => ({ name, conclusion });
  const jobs = JSON.parse(outputs("all", "push").tests).include.map((j) => job(jobName(j)));
  const windows = jobs.filter((j) => j.name.includes("windows"));
  assert.equal(windows.length, 5);
  assert.equal(ranWindows(jobs), true);
  assert.equal(ranWindows(jobs.filter((j) => !windows.includes(j))), false);
  for (const missed of windows) {
    assert.equal(ranWindows(jobs.filter((j) => j !== missed)), false, missed.name);
    assert.equal(ranWindows(jobs.map((j) => (j === missed ? { ...j, conclusion: "skipped" } : j))), false, missed.name);
  }
  // The names are ci.yml's.
  const yml = readFileSync(new URL("../.github/workflows/ci.yml", import.meta.url), "utf8").split(/\r?\n/);
  assert.ok(yml.includes(`    name: ${jobName({ os: "${{ matrix.os }}", part: "${{ matrix.part }}" })}`));
});
