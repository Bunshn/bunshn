import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import { broken, grown, thawed } from "./protocol.mjs";

test("golden lines may be appended to, frozen ones not", () => {
  const before = "A::B 0102\nC 03\n";
  assert.deepEqual(broken(before, "A::B 010203\nC 03\nD 04\n"), []);
  assert.deepEqual(thawed(before, "A::B 010203\nC 03\n"), ["A::B"]);
  assert.deepEqual(thawed(before, "A::B 0102\nC 03\nD 04\n"), []);
  assert.deepEqual(thawed(before, "A::B 0102\n"), ["C"]);
});

test("a variant added to a frozen enum is caught", () => {
  const read = (f) => readFileSync(new URL(`../../crates/bunshn-protocol/${f}`, import.meta.url), "utf8").replace(/\r/g, "");
  const [frozen, source] = [read("tests/frozen.txt"), read("src/lib.rs")];
  assert.match(frozen, /^enum UpdateStep /m);
  assert.deepEqual(grown(frozen, source), []);
  const more = source.replace(/(pub enum UpdateStep \{[^}]*Failed,\n)/, "$1    Paused,\n");
  assert.notEqual(more, source);
  assert.deepEqual(grown(frozen, more), ["enum UpdateStep"]);
});
