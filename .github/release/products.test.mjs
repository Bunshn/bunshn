// The table in docs/RELEASING.md, "Which product a commit releases".
import assert from "node:assert/strict";
import test from "node:test";
import { bump, products } from "./products.mjs";

const both = ["desktop", "mobile"];
const phone = "mobile/android/app/build.gradle.kts";
const desk = "crates/bunshn-desktop/src/main.rs";
const protocol = "crates/bunshn-protocol/src/lib.rs";
const client = "crates/bunshn-client/src/lib.rs";

test("only mobile/", () => assert.deepEqual(products("feat: x", [phone]), ["mobile"]));

test("anything else that is not shared", () => {
  assert.deepEqual(products("feat: x", [desk]), ["desktop"]);
  assert.deepEqual(products("fix: x", ["Cargo.lock", "docs/RELEASING.md"]), ["desktop"]);
});

test("mobile/ and desktop files", () => assert.deepEqual(products("feat: x", [phone, desk]), both));

test("a shared crate", () => {
  assert.deepEqual(products("feat: x", [protocol]), both);
  assert.deepEqual(products("fix: x", [client]), both);
});

test("a scope picks one product", () => {
  assert.deepEqual(products("feat(desktop): x", [protocol]), ["desktop"]);
  assert.deepEqual(products("fix(mobile): x", [desk]), ["mobile"]);
  assert.deepEqual(products("feat(mobile)!: x", [phone, desk]), ["mobile"]);
  assert.deepEqual(products("feat(chat): x", [desk]), ["desktop"]);
});

test("a breaking change to a shared crate releases both, whatever the scope", () => {
  assert.deepEqual(products("feat(desktop)!: x", [protocol]), both);
  assert.deepEqual(products("fix(mobile): x\n\nBREAKING CHANGE: y", [client]), both);
});

test("another protocol is at least a minor release", () => {
  assert.equal(bump(null, "9", "10"), "minor");
  assert.equal(bump("patch", "9", "10"), "minor");
  assert.equal(bump("major", "9", "10"), "major");
  assert.equal(bump("patch", "10", "10"), "patch");
  assert.equal(bump(null, "10", "10"), null);
});
