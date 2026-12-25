import assert from "node:assert/strict";
import test from "node:test";
import { broken, thawed } from "./protocol.mjs";

test("golden lines may be appended to, frozen ones not", () => {
  const before = "A::B 0102\nC 03\n";
  assert.deepEqual(broken(before, "A::B 010203\nC 03\nD 04\n"), []);
  assert.deepEqual(thawed(before, "A::B 010203\nC 03\n"), ["A::B"]);
  assert.deepEqual(thawed(before, "A::B 0102\nC 03\nD 04\n"), []);
  assert.deepEqual(thawed(before, "A::B 0102\n"), ["C"]);
});
