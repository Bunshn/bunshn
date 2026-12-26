// The APK that the start test installs first (release.yml `start-apk`): that of the newest release
// of the same line that is older than VERSION and that the release workflow attested. Whoever may
// write to the repository can make a release with any number and any file.
//   node packaging/release/previous-apk.mjs VERSION   # into previous/; needs gh
import { execFileSync } from "node:child_process";
import { rmSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { TAG } from "./products.mjs";

// [X, Y, Z, N]; a release has no N, and is compared with releases only.
const parse = (v) => /^(\d+)\.(\d+)\.(\d+)(?:-dev\.(\d+))?$/.exec(v)?.slice(1).map((n) => (n ? Number(n) : -1));
const compare = (a, b) => a.map((n, i) => n - b[i]).find((d) => d) ?? 0;

/** The tags of `version`'s line that are older than it, newest first. */
export function older(tags, version) {
  const now = parse(version);
  if (!now) throw new Error(`not a version: ${version}`);
  return tags
    .map((tag) => [tag, tag.startsWith(TAG.mobile) && parse(tag.slice(TAG.mobile.length))])
    .filter(([, v]) => v && v[3] < 0 === now[3] < 0 && compare(v, now) < 0)
    .sort(([, a], [, b]) => compare(b, a))
    .map(([tag]) => tag);
}

function main(version) {
  const repo = process.env.GITHUB_REPOSITORY ?? "Bunshn/bunshn";
  const gh = (...a) => execFileSync("gh", a, { encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] });
  const tags = gh(
    "api", "--paginate", `repos/${repo}/releases?per_page=100`,
    "--jq", '.[] | select((.draft | not) and any(.assets[]; .name | endswith("-arm64.apk"))) | .tag_name',
  ).split("\n");
  const branch = version.includes("-dev.") ? "dev" : "main";
  for (const tag of older(tags, version)) {
    const name = `bunshn-mobile-${tag.slice(TAG.mobile.length)}-arm64.apk`;
    const apk = `previous/${name}`;
    gh("release", "download", tag, "-R", repo, "-p", name, "-D", "previous", "--clobber");
    try {
      gh("attestation", "verify", apk, "-R", repo, "--signer-workflow", `${repo}/.github/workflows/release.yml`, "--source-ref", `refs/heads/${branch}`);
      console.log(`over: ${tag}`);
      return;
    } catch {
      console.log(`::warning::${tag} is passed over: the release workflow did not attest its APK from ${branch}`);
      rmSync(apk);
    }
  }
  console.log("over: nothing");
}

if (process.argv[1] === fileURLToPath(import.meta.url)) main(process.argv[2]);
