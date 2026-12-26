import assert from "node:assert/strict";
import test from "node:test";
import { older } from "./previous-apk.mjs";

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
