// The install lines, as people paste them, against a small web server on this computer:
//   node --test scripts/install.test.mjs
// It makes tiny stand-ins for the programs, packages them as a release does, and signs them with a
// throwaway key. In a copy of the scripts it changes the address and the key; on Windows also the
// product name (BunshnTest...), so a Bunshn that is installed here is left alone.
// INSTALL_SHELL=pwsh (or powershell) runs only that one; the two can run side by side.
//   INSTALL_FILES=dist VERSION=0.5.0 node --test scripts/install.test.mjs
// installs the files of a release that is about to go out, with the key in the scripts. In CI only.
// Needs, for the stand-ins: a C compiler and, on Linux, dpkg-deb; on Windows makensis on PATH.
import assert from "node:assert/strict";
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import * as fs from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { delimiter, join } from "node:path";
import { after, before, describe, test } from "node:test";
import { fileURLToPath } from "node:url";

const at = (path) => fileURLToPath(new URL(`../${path}`, import.meta.url));
const windows = process.platform === "win32";
const mac = process.platform === "darwin";
const linux = !windows && !mac;
const ci = !!process.env.CI;
const real = process.env.INSTALL_FILES;
if (real && !ci) throw new Error("INSTALL_FILES would replace the Bunshn of this computer: only in CI");

const system = windows ? "windows-x86_64" : mac ? "macos-aarch64" : "linux-x86_64";
const packageOf = (v) => `bunshn-${v}-${system}${windows ? "-setup.exe" : mac ? ".zip" : ".tar.gz"}`;
const listOf = (v) => `bunshn-${v}-${mac ? "macos-" : ""}update.txt`;
const script = windows ? "install.ps1" : "install.sh";
const source = fs.readFileSync(at(`scripts/${script}`), "utf8");

const work = fs.realpathSync.native(fs.mkdtempSync(join(tmpdir(), "bunshn-install-test-")));
const releases = join(work, "releases");
const home = join(work, "home");
const temp = join(work, "temp");
for (const d of [releases, home, temp]) fs.mkdirSync(d);

const shells = process.env.INSTALL_SHELL ? [process.env.INSTALL_SHELL] : windows ? ["powershell", "pwsh"] : ["sh"];
const product = real ? "Bunshn" : `BunshnTest${shells.length === 1 ? `-${shells[0]}` : ""}`;
const UNINSTALL = `HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\${product}`;
const app = windows
  ? ci ? join(process.env.LOCALAPPDATA, "Programs", product) : join(work, "app")
  : mac ? join(home, "Applications", "Bunshn.app") : join(home, ".local/share/bunshn-app");
const programs = mac ? join(app, "Contents/MacOS") : app;
const exe = (name) => join(programs, windows ? `${name}.exe` : name);
const licences = mac ? join(app, "Contents/Resources/licences") : join(app, "licences");
const data = windows
  ? real ? join(process.env.APPDATA, "bunshn") : join(work, "data")
  : mac ? join(home, "Library/Application Support/bunshn") : join(home, ".local/share/bunshn");

// ---- the releases ----

const sha256 = (file) => createHash("sha256").update(fs.readFileSync(file)).digest("hex");
const sshKey = (hex) => `ssh-ed25519 ${Buffer.from(`0000000b7373682d6564323535313900000020${hex}`, "hex").toString("base64")}`;
const node = (args, options) => execFileSync(process.execPath, args, { encoding: "utf8", ...options });

function newKey(name) {
  const file = join(work, name);
  const hex = node([at("packaging/release/sign.mjs"), "new-key", file]).trim();
  fs.writeFileSync(`${file}.pub`, `${hex}\n`);
  return { ssh: sshKey(hex), env: { UPDATE_KEY: fs.readFileSync(file, "utf8"), UPDATE_KEYS: `${file}.pub` } };
}

const folderOf = (v) => join(releases, `v${v}`);

function signList(v, key) {
  node([at("packaging/release/sign.mjs"), v, ...(mac ? ["macos"] : [])], { cwd: folderOf(v), env: { ...process.env, ...key.env } });
}

function compile(out, says, more = []) {
  const code = join(work, windows ? "standin.cs" : "standin.c");
  if (windows) {
    fs.writeFileSync(code, `class P { static void Main(string[] a) { if (a.Length > 0 && a[0] == "--version") System.Console.WriteLine("${says}"); else System.Threading.Thread.Sleep(600000); } }`);
    execFileSync(join(process.env.SystemRoot, "Microsoft.NET/Framework64/v4.0.30319/csc.exe"), ["/nologo", `/out:${out}`, code]);
  } else {
    fs.writeFileSync(code, `#include <stdio.h>\n#include <string.h>\n#include <unistd.h>\nint main(int n, char **a) { if (n > 1 && !strcmp(a[1], "--version")) puts("${says}"); else sleep(600); return 0; }\n`);
    execFileSync("cc", ["-o", out, code, ...more], { env: { ...process.env, MACOSX_DEPLOYMENT_TARGET: "12.0" } });
  }
}

/** A release of stand-ins, packaged by the scripts that package a real one. */
function build(v, key, { server = v, desktopNeeds = [] } = {}) {
  const dir = join(work, `bunshn-${v}-${system}`);
  fs.mkdirSync(join(dir, "licences"), { recursive: true });
  fs.writeFileSync(join(dir, "licences", "LICENSE"), "a licence\n");
  const end = windows ? ".exe" : "";
  compile(join(dir, `bunshn-server${end}`), `bunshn-server ${server}`);
  compile(join(dir, `bunshn-desktop${end}`), `bunshn-desktop ${v}`, desktopNeeds);
  if (mac) compile(join(dir, "bunshn-updater"), `bunshn-updater ${v}`);
  if (windows) execFileSync("pwsh", ["-NoProfile", "-File", at("packaging/windows/package.ps1"), "-Dir", dir, "-Version", v, "-Product", product]);
  else execFileSync("sh", [at(`packaging/${mac ? "macos" : "linux"}/package.sh`), dir, v], { stdio: "pipe" });
  fs.mkdirSync(folderOf(v));
  fs.renameSync(join(work, packageOf(v)), join(folderOf(v), packageOf(v)));
  signList(v, key);
}

/** A release that only has to be refused, with the package of 1.0.0. */
function copy(v, key, spoil = () => {}) {
  fs.mkdirSync(folderOf(v));
  fs.copyFileSync(join(folderOf("1.0.0"), packageOf("1.0.0")), join(folderOf(v), packageOf(v)));
  signList(v, key);
  spoil(join(folderOf(v), listOf(v)), join(folderOf(v), packageOf(v)));
}

/** What GitHub's API says of a release. The notes try to look like fields. */
const release = (v, files = fs.readdirSync(folderOf(v))) => ({
  url: "x", tag_name: `v${v}`, name: `v${v}`, draft: false,
  assets: files.map((name) => ({ url: "x", name, uploader: { login: "x" }, digest: null })),
  body: `{"tag_name": "v99.0.0-dev.1", "name": "${packageOf("99.0.0-dev.1")}"},\n"tag_name": "v99.0.0"`,
});

// ---- the web server ----

let served, base, latest, all;
const asked = [];
const server = createServer((request, answer) => {
  const url = new URL(request.url, "http://localhost");
  asked.push(url.pathname);
  const send = (body, type = "text/plain; charset=utf-8") => answer.writeHead(200, { "content-type": type }).end(body);
  if (url.pathname === `/${script}`) return send(served.slice(0, Number(url.searchParams.get("cut") ?? served.length)));
  if (url.pathname === "/releases/latest") return send(JSON.stringify(latest), "application/json");
  if (url.pathname === "/releases") return send(JSON.stringify(all, null, 2), "application/json");
  const file = /^\/download\/(v[\w.-]+)\/([\w.-]+)$/.exec(url.pathname);
  const path = file && join(releases, file[1], file[2]);
  if (path && fs.existsSync(path)) return send(fs.readFileSync(path), "application/octet-stream");
  answer.writeHead(404).end();
});

function replaceOne(text, line, by) {
  assert.equal(text.match(new RegExp(line.source, "gm"))?.length, 1, `${line} is there once`);
  return text.replace(new RegExp(line.source, "m"), () => by);
}

// ---- running a line ----

function start(command, args, env) {
  return new Promise((done, failed) => {
    const child = spawn(command, args, { env, cwd: work, stdio: ["ignore", "pipe", "pipe"] });
    let out = "";
    child.stdout.on("data", (d) => (out += d));
    child.stderr.on("data", (d) => (out += d));
    child.on("error", failed);
    child.on("close", (code) => done({ code, out }));
  });
}

/** The line with these options: `dev`, `version`, `uninstall`. */
function line(shell, { dev, version, uninstall, cut, env } = {}) {
  const url = `${base}/${script}${cut === undefined ? "" : `?cut=${cut}`}`;
  const all = { ...process.env, ...env };
  if (windows) {
    Object.assign(all, { TEMP: temp, TMP: temp });
    const options = `${dev ? " -Dev" : ""}${version ? ` -Version ${version}` : ""}${uninstall ? " -Uninstall" : ""}`;
    const text = options ? `& ([scriptblock]::Create((irm ${url})))${options}` : `irm ${url} | iex`;
    return start(shell, ["-NoProfile", "-NonInteractive", "-Command", text], all);
  }
  Object.assign(all, { HOME: home });
  delete all.XDG_DATA_HOME;
  const options = `${dev ? " --dev" : ""}${version ? ` --version ${version}` : ""}${uninstall ? " --uninstall" : ""}`;
  return start(shell, ["-c", `curl -fsSL '${url}' | ${shell}${options ? ` -s --${options}` : ""}`], all);
}

/** Every file that the script may touch, by content. */
function state() {
  const found = {};
  const walk = (path) => {
    const stat = fs.lstatSync(path, { throwIfNoEntry: false });
    if (!stat) return;
    if (stat.isDirectory()) for (const f of fs.readdirSync(path)) walk(join(path, f));
    else found[path] = stat.isSymbolicLink() ? fs.readlinkSync(path) : sha256(path);
  };
  for (const root of windows ? [app, data, temp] : [home]) walk(root);
  return found;
}

const says = (name) => execFileSync(exe(name), ["--version"], { encoding: "utf8" }).trim().split(" ").pop();
function installed(v, { window = true } = {}) {
  assert.equal(says("bunshn-server"), v);
  if (window) assert.equal(says("bunshn-desktop"), v);
  assert.ok(fs.existsSync(join(data, "bunshn.db")), "the data is still there");
  if (windows) assert.deepEqual(fs.readdirSync(temp), []);
  else assert.deepEqual(fs.readdirSync(join(app, "..")).filter((f) => f.startsWith(".bunshn-install")), []);
}

async function works(shell, options) {
  const { code, out } = await line(shell, options);
  assert.equal(code, 0, out);
  return out;
}

async function refuses(shell, options, why, { untouched = true } = {}) {
  const was = state();
  const { code, out } = await line(shell, options);
  assert.notEqual(code, 0, out);
  assert.match(out.replace(/\s+/g, " "), why);
  if (untouched) assert.match(out, /Nothing was changed/);
  assert.deepEqual(state(), was);
}

/** A folder for the front of PATH, with a stand-in for one tool. */
function shim(tool, body) {
  const dir = fs.mkdtempSync(join(work, "shim-"));
  fs.writeFileSync(join(dir, tool), `#!/bin/sh\n${body}\n`, { mode: 0o755 });
  return { PATH: `${dir}${delimiter}${process.env.PATH}` };
}

// ---- the tests ----

before(async () => {
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  base = `http://127.0.0.1:${server.address().port}`;
  served = windows
    ? replaceOne(source, /^ {4}\$api, \$files = .*$/, `    $api, $files = '${base}/releases', '${base}/download'`)
    : replaceOne(source, /^ {4}api=\S+ files=\S+$/, `    api=${base}/releases files=${base}/download`);
  fs.mkdirSync(data, { recursive: true });
  if (!fs.existsSync(join(data, "bunshn.db"))) fs.writeFileSync(join(data, "bunshn.db"), "threads\n");

  if (real) {
    const v = process.env.VERSION;
    fs.cpSync(real, folderOf(v), { recursive: true });
    latest = release(v);
    all = [latest];
    return;
  }
  const [key, other] = [newKey("key"), newKey("other")];
  served = windows
    ? replaceOne(replaceOne(served, /^ {4}\$keys = .*$/, `    $keys = @('${key.ssh}')`), /^ {4}\$product = .*$/, `    $product = '${product}'`)
    : replaceOne(served, /^ {4}keys='[^']*'$/, `    keys='${key.ssh}'`);
  if (windows && !ci) execFileSync("reg", ["add", UNINSTALL, "/v", "InstallLocation", "/d", app, "/f"]);

  build("1.0.0", key);
  build("1.1.0-dev.10", key);
  const edit = (file, change) => fs.writeFileSync(file, change(fs.readFileSync(file)));
  copy("1.1.0-dev.9", key);
  copy("2.0.0", other);
  copy("2.0.1", key, (list) => fs.rmSync(`${list}.sig`));
  copy("2.0.2", key, (list) => ["", ".sig"].forEach((end) => fs.copyFileSync(join(folderOf("1.0.0"), listOf("1.0.0") + end), list + end)));
  copy("2.0.3", key, (_, file) => edit(file, (b) => ((b[b.length >> 1] ^= 1), b)));
  copy("2.0.4", key, (_, file) => edit(file, (b) => b.subarray(0, -1)));
  copy("2.0.5", key, (list) => edit(list, (b) => Buffer.from(b.toString().replace(/^[0-9a-f]{64} (?=\d+ bunshn-)/m, `${"0".repeat(64)} `))));
  copy("2.0.6", key, (_, file) => edit(file, (b) => Buffer.concat([b, Buffer.from("x")])));
  if (!windows) build("2.1.0", key, { server: "something else" });
  if (linux) {
    const library = join(work, "libbunshnstandin-x11.so.0");
    fs.writeFileSync(join(work, "empty.c"), "");
    execFileSync("cc", ["-shared", "-o", library, "-Wl,-soname,libbunshnstandin-x11.so.0", join(work, "empty.c")]);
    build("2.2.0", key, { desktopNeeds: ["-Wl,--no-as-needed", library] });
    fs.rmSync(library);
  }
  latest = release("1.0.0");
  // The highest is neither the first nor the last, and a newer one has no file for this system.
  all = [release("1.1.0-dev.11", ["bunshn-1.1.0-dev.11-other.zip"]), release("1.1.0-dev.9"), release("1.1.0-dev.10"), { ...release("1.0.0"), tag_name: "mobile-v9.0.0-dev.1" }, latest];
});

after(() => {
  server.close();
  if (windows && !real) try { execFileSync("reg", ["delete", UNINSTALL, "/f"], { stdio: "ignore" }); } catch {}
  fs.rmSync(work, { recursive: true, force: true, maxRetries: 5 });
});

test("the scripts trust the keys that the updater trusts", () => {
  const keys = fs.readFileSync(at("crates/bunshn-update/update-keys.txt"), "utf8").split("\n").map((l) => l.trim()).filter((l) => l && !l.startsWith("#")).map(sshKey);
  const sh = /^ {4}keys='([^']*)'$/m.exec(fs.readFileSync(at("scripts/install.sh"), "utf8").replaceAll("\r", ""))[1];
  const ps = /^ {4}\$keys = @\((.*)\)$/m.exec(fs.readFileSync(at("scripts/install.ps1"), "utf8").replaceAll("\r", ""))[1];
  assert.deepEqual(sh.split("\n"), keys);
  assert.deepEqual(ps.split(",").map((k) => k.trim().replace(/^'|'$/g, "")), keys);
});

test("the updater of macOS, which runs outside the app, counts as Bunshn", { skip: windows }, () => {
  const running = /^running\(\) \{\n[\s\S]*?^\}$/m.exec(source.replaceAll("\r", ""))[0];
  const check = (program) => spawnSync("sh", ["-c", `${running}\nps() { echo "$program"; }\nrunning`], {
    env: { PATH: process.env.PATH, system: "macos", app: join(work, "nothing"), data: "/Users/a/Library/Application Support/bunshn", program },
  }).status;
  assert.equal(check("/Users/a/Library/Application Support/bunshn-app/0123456789abcdef/bunshn-updater"), 0);
  assert.equal(check("/Users/b/Library/Application Support/bunshn-app/0123456789abcdef/bunshn-updater"), 1);
});

for (const shell of shells) {
  describe(`${script} in ${shell}`, () => {
    if (real) {
      const v = process.env.VERSION;
      const options = { dev: v.includes("-dev.") };
      test("the release installs, again over itself, and goes", async () => {
        // The runner has no libraries for a window (Linux).
        await works(shell, options);
        installed(v, { window: !linux });
        await works(shell, options);
        installed(v, { window: !linux });
        await works(shell, { uninstall: true });
        assert.ok(!fs.existsSync(app));
        assert.equal(fs.readFileSync(join(data, "bunshn.db"), "utf8"), "threads\n");
      });
      return;
    }

    test("a script that was cut off runs nothing", async () => {
      const end = served.trimEnd().length;
      const cuts = [0.2, 0.5, 0.8].map((part) => Math.floor(end * part));
      for (let back = 1; back <= (windows ? 3 : 20); back++) cuts.push(end - back);
      const was = state();
      for (const cut of cuts) {
        asked.length = 0;
        await line(shell, { cut });
        assert.deepEqual(asked, [`/${script}`], `cut at ${cut} of ${end}`);
      }
      assert.deepEqual(state(), was);
    });

    test("the stable line installs the latest release", async () => {
      const out = await works(shell);
      assert.match(out, /signed by Bunshn[\s\S]*the signed one[\s\S]*1\.0\.0 is installed/);
      installed("1.0.0");
      if (linux) assert.equal(fs.readlinkSync(join(home, ".local/bin/bunshn-desktop")), exe("bunshn-desktop"));
    });

    // Of releases that the server does not have: the message says which one it chose.
    test("on macOS it takes the newest test build that has all its files", { skip: windows }, async () => {
      const env = shim("uname", 'case $1 in -s) echo Darwin ;; *) echo arm64 ;; esac');
      const dir = env.PATH.split(delimiter)[0];
      fs.writeFileSync(join(dir, "sysctl"), "#!/bin/sh\necho 1\n", { mode: 0o755 });
      fs.writeFileSync(join(dir, "sw_vers"), "#!/bin/sh\necho 26.0\n", { mode: 0o755 });
      const files = (v, ...ends) => release(v, ends.map((end) => `bunshn-${v}-${end}`));
      const [zip, list] = ["macos-aarch64.zip", "macos-update.txt"];
      const was = [latest, all];
      latest = files("9.0.0", "linux-x86_64.tar.gz", "update.txt");
      all = [files("9.1.0-dev.4", "linux-x86_64.tar.gz", "update.txt"), files("9.1.0-dev.3", zip), files("9.1.0-dev.1", zip, list), files("9.1.0-dev.2", zip, list), latest];
      try {
        await refuses(shell, { dev: true, env }, /There is no bunshn-9\.1\.0-dev\.2-macos-update\.txt/);
        await refuses(shell, { env }, /only test builds for macOS yet.*--dev/);
      } finally {
        [latest, all] = was;
      }
    });

    const refused = {
      "2.0.0": ["signed by another key", /not signed by Bunshn/],
      "2.0.1": ["without a signature", /There is no .*\.sig/],
      "2.0.2": ["with the signed list of another version", /not of Bunshn 2\.0\.2/],
      "2.0.3": ["with a changed file", /not the signed file/],
      "2.0.4": ["with a file that is too short", /signed size/],
      "2.0.5": ["with a changed list", /not signed by Bunshn/],
      "2.0.6": ["with a file that is too long", /signed size|download failed/],
      "3.0.0": ["that is not there", /There is no /],
      "1.0": ["that is no version", /not a version/],
    };
    for (const [version, [what, why]] of Object.entries(refused)) test(`refuses a release ${what}`, () => refuses(shell, { version }, why));

    test("refuses while Bunshn runs", async () => {
      const running = spawn(exe("bunshn-server"), [], { stdio: "ignore" });
      await new Promise((done, failed) => running.on("spawn", done).on("error", failed));
      try {
        await refuses(shell, { dev: true }, /Bunshn is running/);
        await refuses(shell, { uninstall: true }, /Bunshn is running/);
      } finally {
        await new Promise((done) => running.on("close", done).kill());
      }
    });

    test("refuses while the updater runs", { skip: !mac }, async () => {
      const folder = join(`${data}-app`, "0123456789abcdef");
      fs.mkdirSync(folder, { recursive: true });
      fs.copyFileSync(exe("bunshn-updater"), join(folder, "bunshn-updater"));
      const running = spawn(join(folder, "bunshn-updater"), [], { stdio: "ignore" });
      await new Promise((done, failed) => running.on("spawn", done).on("error", failed));
      try {
        await refuses(shell, { dev: true }, /Bunshn is running/);
      } finally {
        await new Promise((done) => running.on("close", done).kill());
        fs.rmSync(`${data}-app`, { recursive: true });
      }
    });

    test("the stable line refuses a test build that is marked as the latest release", async () => {
      const was = latest;
      latest = release("1.1.0-dev.10");
      try {
        await refuses(shell, {}, /names a test build, 1\.1\.0-dev\.10, as the latest release/);
      } finally {
        latest = was;
      }
    });

    test("refuses what does not come by the protocol of the address", async () => {
      const was = served;
      served = served.replace(`${base}/releases`, "https://127.0.0.1:1/releases");
      try {
        await refuses(shell, { version: "1.0.0" }, windows ? /not secure: http:/ : /download failed: .*rotocol "?http/);
      } finally {
        served = was;
      }
    });

    test("refuses another processor", () =>
      refuses(shell, {
        env: windows ? { PROCESSOR_ARCHITECTURE: "ARM64" } : mac ? shim("sysctl", "echo 0") : shim("uname", '[ "$1" = -m ] && echo aarch64 || echo Linux'),
      }, /needs (a 64-bit Intel|Apple Silicon)/));

    if (!windows) {
      test("refuses without ssh-keygen, or with an old one", async () => {
        const without = join(work, "without");
        fs.mkdirSync(without);
        for (const dir of ["/usr/bin", "/bin", "/usr/sbin", "/sbin"])
          for (const f of fs.readdirSync(dir)) if (f !== "ssh-keygen" && !fs.existsSync(join(without, f))) try { fs.symlinkSync(join(dir, f), join(without, f)); } catch {}
        await refuses(shell, { env: { PATH: without } }, /ssh-keygen is missing.*openssh/);
        await refuses(shell, { env: shim("ssh-keygen", "echo 'unknown option -- Y' >&2; exit 1") }, /too old/);
      });
      test("refuses a version whose server does not run here", () => refuses(shell, { version: "2.1.0" }, /does not run/));
    }

    if (mac) test("refuses a download that macOS has quarantined, and leaves the mark", async () => {
      const log = join(work, "xattr.log");
      const tools = shim("curl", `/usr/bin/curl "$@" || exit\nwhile [ $# -gt 1 ]; do\n  case $1$2 in -o*.zip) xattr -w com.apple.quarantine '0081;0;test;' "$2" ;; esac\n  shift\ndone`);
      fs.writeFileSync(join(tools.PATH.split(delimiter)[0], "xattr"), `#!/bin/sh\necho "$@" >> '${log}'\nexec /usr/bin/xattr "$@"\n`, { mode: 0o755 });
      await refuses(shell, { version: "1.0.0", env: tools }, /quarantined/);
      assert.doesNotMatch(fs.readFileSync(log, "utf8"), /^-\w*[dc]/m);
    });

    // Outside the temporary home, so not on your computer.
    if (!windows && ci) test("refuses beside a Bunshn that was installed in another way", async () => {
      const [path, why] = mac ? ["/Applications/Bunshn.app", /in \/Applications already/] : ["/usr/lib/bunshn", /apt remove bunshn/];
      assert.ok(!fs.existsSync(path));
      execFileSync("sudo", ["mkdir", path]);
      if (linux) execFileSync("sudo", ["touch", `${path}/bunshn-desktop`]);
      try {
        await refuses(shell, {}, why);
      } finally {
        execFileSync("sudo", ["rm", "-r", path]);
      }
    });

    test("the dev line updates to the highest test build, and repairs it", async () => {
      await works(shell, { dev: true });
      installed("1.1.0-dev.10");
      fs.rmSync(join(licences, "LICENSE"));
      await works(shell, { dev: true });
      installed("1.1.0-dev.10");
      assert.ok(fs.existsSync(join(licences, "LICENSE")));
    });

    test("goes back to an older version only when that is named", async () => {
      await refuses(shell, {}, /1\.1\.0-dev\.10 is installed, which is newer than 1\.0\.0/);
      await works(shell, { version: "1.0.0" });
      installed("1.0.0");
    });

    if (linux) test("installs for a machine without a library of the window, and names the package", async () => {
      const out = await works(shell, { version: "2.2.0" });
      installed("2.2.0", { window: false });
      assert.match(out, /The window cannot start yet: missing libbunshnstandin-x11\.so\.0/);
      assert.match(out, /apt install libbunshnstandin-x11-0/);
    });

    test("uninstall leaves the threads and settings", async () => {
      await works(shell, { uninstall: true });
      assert.ok(!fs.existsSync(app));
      if (linux) assert.deepEqual(fs.readdirSync(join(home, ".local/bin")), []);
      assert.equal(fs.readFileSync(join(data, "bunshn.db"), "utf8"), "threads\n");
      if (windows && !ci) execFileSync("reg", ["add", UNINSTALL, "/v", "InstallLocation", "/d", app, "/f"]);
    });

    if (!windows) test("leaves a folder that is not Bunshn's alone", async () => {
      fs.mkdirSync(app, { recursive: true });
      fs.writeFileSync(join(app, "mine.txt"), "mine\n");
      await refuses(shell, { uninstall: true }, /not a Bunshn install/);
      await refuses(shell, {}, /not a Bunshn install/);
      fs.rmSync(app, { recursive: true });
    });
  });
}
