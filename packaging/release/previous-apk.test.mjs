import assert from "node:assert/strict";
import test from "node:test";
import { main, older } from "./previous-apk.mjs";

const tags = [
  "mobile-v0.2.0-dev.9", "mobile-v0.2.0-dev.22", "mobile-v0.2.0-dev.9999", "mobile-v0.3.0-dev.1",
  "mobile-v0.1.0", "mobile-v0.2.0", "v0.5.0-dev.1", "mobile-vx", "",
];

test("only older releases of the phone app's own line, newest first", () => {
  assert.deepEqual(older(tags, "0.2.0-dev.23"), ["mobile-v0.2.0-dev.22", "mobile-v0.2.0-dev.9"]);
  assert.deepEqual(older(tags, "0.2.0"), ["mobile-v0.1.0"]);
  assert.deepEqual(older(tags, "0.1.0"), []);
  assert.throws(() => older(tags, ""));
});

const apk = (v) => `bunshn-mobile-${v}-arm64.apk`;

/** A `gh` with these releases ([version, file]); `attested` gives the name a file was attested as. */
function fake(releases, attested) {
  const downloaded = [];
  const gh = (...a) => {
    if (a[0] === "api") return releases.map(([v, file = apk(v)]) => `mobile-v${v}\t${file}\n`).join("");
    if (a[0] === "release") return void downloaded.push(a[2]);
    const subject = [{ name: attested(a[2].slice("previous/".length)) }];
    return JSON.stringify([{ verificationResult: { statement: { subject } } }]);
  };
  return { gh, downloaded };
}

test("an APK attested under another version's name is passed over", () => {
  const { gh, downloaded } = fake([["0.2.0-dev.3"], ["0.2.0-dev.2"]], (file) =>
    file === apk("0.2.0-dev.3") ? apk("0.2.0-dev.1") : file,
  );
  main("0.2.0-dev.4", gh);
  assert.deepEqual(downloaded, ["mobile-v0.2.0-dev.3", "mobile-v0.2.0-dev.2"]);
});

test("fails if there are older releases and none can be verified", () => {
  const { gh } = fake([["0.2.0-dev.1"]], () => {
    throw new Error("unreachable");
  });
  assert.throws(() => main("0.2.0-dev.2", gh), /could be verified/);
});

test("a release without the APK of its own name is no candidate", () => {
  const { gh, downloaded } = fake([["0.2.0-dev.2", "other-arm64.apk"], ["0.2.0-dev.1"]], (file) => file);
  main("0.2.0-dev.3", gh);
  assert.deepEqual(downloaded, ["mobile-v0.2.0-dev.1"]);
});

test("the first release of a line passes with nothing to install over", () => {
  const { gh, downloaded } = fake([["0.2.0-dev.1"]], (file) => file);
  main("0.2.0", gh);
  assert.deepEqual(downloaded, []);
});
