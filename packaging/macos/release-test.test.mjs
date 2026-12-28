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

// `$S/starts` says what each start of the old version comes to: "ok", "ok by feed" (only if the feed
// has the list and leads to the real files), "hangs", or why it downloaded nothing.
const PROGRAMS = {
  sleep: "exit 0",
  codesign: "exit 0",
  pgrep: '[ "$2" != bunshn-updater ] && [ -e "$S/runs" ]',
  pkill: '[ "$3" != bunshn-updater ] && [ -e "$S/runs" ] && rm "$S/runs"',
  gh: `case "$*" in
api*tag_name*) printf "0.5.0-dev.1\\n0.5.0-dev.2\\n" ;;
api*) [ ! -e "$S/no-list" ] && echo '["the list"]' ;;
esac`,
  curl: `[[ "$*" != *127.0.0.1* ]] || PATH=\${PATH#*:} exec curl "$@"
[[ "$*" != */releases/download/* ]] || { [ ! -e "$S/no-files" ]; exit; }
printf "HTTP/2 200\\r\\nx-ratelimit-remaining: %s\\r\\n" "$(cat "$S/left")"`,
  python3: 'if [ -e "$S/no-port" ]; then echo "no port"; else PATH=${PATH#*:} exec python3 "$@"; fi',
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
if [ "$now" = "ok by feed" ]; then
    file=/download/v0.5.0-dev.2/bunshn-0.5.0-dev.2-macos-update.txt
    [ "$(curl -qfsS "$BUNSHN_UPDATE_FEED/releases?per_page=100")" = '["the list"]' ] &&
        [ "$(curl -qfsS -o /dev/null -w '%{redirect_url}' "$BUNSHN_UPDATE_FEED$file")" = "https://github.com/a/b/releases$file" ] &&
        now=ok
fi
case "$now" in
ok) echo 'bunshn 0.5.0-dev.2' > "$updates/ready" ;;
hangs) ;;
*) echo "could not update: $now" >> "$log" ;;
esac`,
};

// `lacks`: "no-list", the job got no list of releases; "no-files", GitHub refuses the files;
// "no-port", the server of the list says something else than its port.
async function run(starts, left, ...lacks) {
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
    for (const l of lacks) fs.writeFileSync(join(S, l), "");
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

  test("with GitHub's limit used up, the update is tested with the list from the job", async () => {
    const { status, said } = await run([LIMIT, "ok by feed"], 0);
    assert.equal(status, 0, said);
    assert.match(said, /Updated from/);
  });

  test("with the limit used up and no list either, nothing is said about the update", async () => {
    for (const lacks of ["no-list", "no-port"]) {
      const { status, said } = await run([LIMIT, LIMIT], 0, lacks);
      assert.equal(status, 0, said);
      assert.match(said, /::warning::Update not tested: .*limit/);
      assert.doesNotMatch(said, /Updated from/);
    }
  });

  test("a second start that hangs fails, whatever the first one said", async () => {
    const { status, said } = await run([LIMIT, "hangs"], 0);
    assert.equal(status, 1, said);
    assert.match(said, /::error::0\.5\.0-dev\.1 has not downloaded/);
  });

  test("a 403 from the files fails, also while the limit is used up", async () => {
    for (const lacks of [[], ["no-list", "no-files"]]) {
      const { status, said } = await run([LIMIT, LIMIT], 0, ...lacks);
      assert.equal(status, 1, said);
    }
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
