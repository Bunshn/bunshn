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

const run = (...a) => execFileSync("gh", a, { encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] });
const apkName = (tag) => `bunshn-mobile-${tag.slice(TAG.mobile.length)}-arm64.apk`;

export function main(version, gh = run) {
  const repo = process.env.GITHUB_REPOSITORY ?? "Bunshn/bunshn";
  const tags = gh(
    "api", "--paginate", `repos/${repo}/releases?per_page=100`,
    "--jq", ".[] | select(.draft | not) | [.tag_name, .assets[].name] | @tsv",
  )
    .split("\n")
    .map((line) => line.trim().split("\t"))
    .filter(([tag, ...assets]) => assets.includes(apkName(tag)))
    .map(([tag]) => tag);
  const branch = version.includes("-dev.") ? "dev" : "main";
  const candidates = older(tags, version);
  for (const tag of candidates) {
    const name = apkName(tag);
    const apk = `previous/${name}`;
    gh("release", "download", tag, "-R", repo, "-p", name, "-D", "previous", "--clobber");
    try {
      const found = JSON.parse(
        gh("attestation", "verify", apk, "-R", repo, "--signer-workflow", `${repo}/.github/workflows/release.yml`, "--source-ref", `refs/heads/${branch}`, "--format", "json"),
      );
      // The check above is of the content only: the name says which version was attested.
      if (!found.some((r) => r.verificationResult.statement.subject.some((s) => s.name === name)))
        throw new Error(`not attested as ${name}`);
      console.log(`over: ${tag}`);
      return;
    } catch (e) {
      console.log(`::warning::${tag} is passed over: its APK could not be verified as attested from ${branch} (${e.message.split("\n")[0]})`);
      rmSync(apk, { force: true });
    }
  }
  if (candidates.length) throw new Error(`no release before ${version} could be verified`);
  console.log("over: nothing");
}

if (process.argv[1] === fileURLToPath(import.meta.url)) main(process.argv[2]);
