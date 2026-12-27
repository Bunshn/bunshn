// packaging/macos/release-test.sh with stand-ins for the Mac, GitHub and Bunshn: no network, no waiting.
//   node --test packaging/macos/release-test.test.mjs
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import * as fs from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, join } from "node:path";
import { describe, test } from "node:test";
import { fileURLToPath } from "node:url";

const script = fileURLToPath(new URL("release-test.sh", import.meta.url));

// `$S/starts` says what each start of the old version comes to: "ok" or why it downloaded nothing.
const PROGRAMS = {
  sleep: "exit 0",
  codesign: "exit 0",
  pgrep: '[ "$2" != bunshn-updater ] && [ -e "$S/runs" ]',
  pkill: '[ "$3" != bunshn-updater ] && [ -e "$S/runs" ] && rm "$S/runs"',
  gh: 'if [ "$1" = api ]; then printf "0.5.0-dev.1\\n0.5.0-dev.2\\n"; fi',
  curl: 'printf "HTTP/2 200\\r\\nx-ratelimit-remaining: %s\\r\\n" "$(cat "$S/left")"',
  ditto: `programs="$HOME/Applications/Bunshn.app/Contents/MacOS"
mkdir -p "$programs"
echo 0.5.0-dev.1 > "$S/version"
for p in bunshn-desktop bunshn-server bunshn-updater; do
    printf '#!/bin/bash\\necho "%s $(cat "$S/version")"\\n' "$p" > "$programs/$p"
    chmod +x "$programs/$p"
done`,
  open: `touch "$S/runs"
updates="$HOME/Library/Application Support/bunshn-app/x"
log="$OUT/data/desktop.log"
if [ -e "$updates/ready" ]; then
    echo 0.5.0-dev.2 > "$S/version"
    echo 'updated from 0.5.0-dev.1 to 0.5.0-dev.2' >> "$log"
    exit
fi
now=$(head -n 1 "$S/starts")
sed 1d "$S/starts" > "$S/rest" && mv "$S/rest" "$S/starts"
mkdir -p "$updates"
if [ "$now" = ok ]; then echo 'bunshn 0.5.0-dev.2' > "$updates/ready"; else echo "could not update: $now" >> "$log"; fi`,
};

async function run(starts, left) {
  const S = fs.mkdtempSync(join(tmpdir(), "bunshn-release-test-"));
  try {
    const bin = join(S, "bin");
    const HOME = join(S, "home");
    const OUT = join(S, "out");
    for (const d of [bin, HOME]) fs.mkdirSync(d);
    for (const [name, text] of Object.entries(PROGRAMS)) {
      fs.writeFileSync(join(bin, name), `#!/bin/bash\n${text}\n`, { mode: 0o755 });
    }
    fs.writeFileSync(join(S, "starts"), `${starts.join("\n")}\n`);
    fs.writeFileSync(join(S, "left"), `${left}`);
    const PATH = `${bin}${delimiter}${process.env.PATH}`;
    const env = { ...process.env, PATH, HOME, S, OUT, CI: "1", GITHUB_REPOSITORY: "a/b" };
    return await new Promise((done) =>
      execFile("bash", [script, "0.5.0-dev.2", OUT], { env }, (e, stdout, stderr) =>
        done({ status: e ? e.code : 0, said: stdout + stderr })),
    );
  } finally {
    fs.rmSync(S, { recursive: true, force: true });
  }
}

const LIMIT = "curl: (56) The requested URL returned error: 403";
const skip = process.platform === "win32" && "bash and its tools";

describe("release-test.sh", { skip, concurrency: true }, () => {
  test("an update that works passes", async () => {
    const { status, said } = await run(["ok"], 60);
    assert.equal(status, 0, said);
    assert.match(said, /Updated from 0\.5\.0-dev\.1 to 0\.5\.0-dev\.2/);
  });

  test("one refused look is made up for by the second start", async () => {
    const { status, said } = await run([LIMIT, "ok"], 60);
    assert.equal(status, 0, said);
    assert.match(said, /Updated from/);
  });

  test("with GitHub's limit for this address used up, nothing is said about the update", async () => {
    const { status, said } = await run([LIMIT, LIMIT], 0);
    assert.equal(status, 0, said);
    assert.match(said, /::warning::Update not tested: .*limit/);
    assert.doesNotMatch(said, /Updated from/);
  });

  test("a 403 that is not the limit fails", async () => {
    const { status, said } = await run([LIMIT, LIMIT], 12);
    assert.equal(status, 1, said);
    assert.match(said, /::error::0\.5\.0-dev\.1 has not downloaded 0\.5\.0-dev\.2/);
  });

  test("another fault fails, also while the limit is used up", async () => {
    const { status, said } = await run([LIMIT, "the signature is wrong"], 0);
    assert.equal(status, 1, said);
  });
});
