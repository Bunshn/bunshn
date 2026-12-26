import assert from "node:assert/strict";
import test from "node:test";
import { ownPr } from "./stable-pr.mjs";

const pr = (number, isCrossRepository, login) => ({ number, isCrossRepository, headRepositoryOwner: { login } });

test("a fork's dev is not this repository's", () => {
  const fork = pr(1, true, "someone");
  assert.equal(ownPr([fork]), undefined);
  assert.equal(ownPr([pr(2, false, "someone")]), undefined);
  assert.equal(ownPr([{ number: 3, headRepositoryOwner: { login: "Bunshn" } }]), undefined);
  assert.equal(ownPr([fork, pr(4, false, "Bunshn")]).number, 4);
});
