// Which product a commit belongs to: desktop (and server), the phone app, or both
// (docs/RELEASING.md). No npm packages: CI runs this without installing any.
import { execFileSync } from "node:child_process";

const git = (...a) => execFileSync("git", a, { encoding: "utf8", maxBuffer: 1 << 26 });
const SHARED = /^crates\/bunshn-(protocol|client|changelog)\//;

export const SCOPE = /^(\w+)\((desktop|mobile)\)(!?:)/;
export const TAG = { desktop: "v", mobile: "mobile-v" };

export function products(message, files) {
  const shared = files.some((f) => SHARED.test(f));
  const breaking = /^\w+(\([^)]*\))?!:|^BREAKING[ -]CHANGE:/m.test(message);
  const scope = SCOPE.exec(message)?.[2];
  if (scope && !(shared && breaking)) return [scope];
  return Object.keys(TAG).filter((p) => shared || files.some((f) => f.startsWith("mobile/") === (p === "mobile")));
}

// Lines the notes leave out, by commit: fixes of what no release had yet, and features the phone has
// no part in. Versions still count them.
// The list can go once v0.5.0 and mobile-v0.2.0 are out from main: no later release has these commits.
export const hidden = {
  desktop: "1232585 91772e5 220d5d2 2004b33 7d98262 55c507a 20da588 c182356 76fa080 d0ca8c8 9bbc4c3 35bff0a 3c141d2 d58c99e f071d17 c01af0b",
  mobile: "1232585 8a291a4 a1a4e91 bfc1b1e",
};
for (const p in hidden) hidden[p] = hidden[p].split(" ");

/** A new protocol is at least a minor release, whatever the commits are called. */
export const bump = (type, before, now) => (before !== now && type !== "major" ? "minor" : type);

// Without renames, so a file moved from one product to the other counts for both.
export const filesOf = (hash) =>
  git("-c", "core.quotePath=false", "show", "--no-renames", "--name-only", "--format=", hash).split("\n").filter(Boolean);

export const fileAt = (ref, path) => git("show", `${ref}:${path}`);

export const protocolAt = (ref) =>
  /^pub const PROTOCOL_VERSION: u32 = (\d+);/m.exec(fileAt(ref, "crates/bunshn-protocol/src/lib.rs"))[1];
