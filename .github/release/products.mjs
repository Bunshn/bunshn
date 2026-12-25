// Which product a commit belongs to: desktop (and server), the phone app, or both
// (docs/RELEASING.md). No npm packages: CI runs this without installing any.
import { execFileSync } from "node:child_process";

const git = (...a) => execFileSync("git", a, { encoding: "utf8", maxBuffer: 1 << 26 });
const SHARED = /^crates\/bunshn-(protocol|client)\//;

export const SCOPE = /^(\w+)\((desktop|mobile)\)(!?:)/;
export const TAG = { desktop: "v", mobile: "mobile-v" };

export function products(message, files) {
  const shared = files.some((f) => SHARED.test(f));
  const breaking = /^\w+(\([^)]*\))?!:|^BREAKING[ -]CHANGE:/m.test(message);
  const scope = SCOPE.exec(message)?.[2];
  if (scope && !(shared && breaking)) return [scope];
  return Object.keys(TAG).filter((p) => shared || files.some((f) => f.startsWith("mobile/") === (p === "mobile")));
}

/** A new protocol is at least a minor release, whatever the commits are called. */
export const bump = (type, before, now) => (before !== now && type !== "major" ? "minor" : type);

// Without renames, so a file moved from one product to the other counts for both.
export const filesOf = (hash) =>
  git("-c", "core.quotePath=false", "show", "--no-renames", "--name-only", "--format=", hash).split("\n").filter(Boolean);

export const fileAt = (ref, path) => git("show", `${ref}:${path}`);

export const protocolAt = (ref) =>
  /^pub const PROTOCOL_VERSION: u32 = (\d+);/m.exec(fileAt(ref, "crates/bunshn-protocol/src/lib.rs"))[1];
