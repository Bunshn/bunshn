// Which commits make a release of one product, and what its page says (docs/RELEASING.md).
// PRODUCT picks it: desktop (and server) or mobile.
import { appendFileSync } from "node:fs";
// Imported, because semantic-release looks for a plugin it only has the name of in the working folder.
import * as analyzer from "@semantic-release/commit-analyzer";
import * as github from "@semantic-release/github";
import * as notes from "@semantic-release/release-notes-generator";
import { bump, filesOf, hidden, products, protocolAt, SCOPE, TAG } from "./products.mjs";

const product = process.env.PRODUCT;
if (!Object.hasOwn(TAG, product)) throw new Error("PRODUCT must be desktop or mobile");
const mobile = product === "mobile";

const preset = { preset: "conventionalcommits" };
const repo = `https://github.com/${process.env.GITHUB_REPOSITORY ?? "Bunshn/bunshn"}`;

// Only this product's commits, without the scope that only chose the product.
const mine = (context) => ({
  ...context,
  commits: context.commits
    .filter((c) => products(c.message, filesOf(c.hash)).includes(product))
    .map((c) => ({ ...c, message: c.message.replace(SCOPE, "$1$3") })),
});

const shown = (context) => ({
  ...context,
  commits: context.commits
    .filter((c) => !hidden[product].some((hash) => c.hash.startsWith(hash)))
    // A BREAKING CHANGE ends with its paragraph, not with whatever a squash put after it.
    .map((c) => ({ ...c, message: c.message.replace(/^(BREAKING[ -]CHANGE:(?:.|\n(?!\n))*)[\s\S]*/m, "$1") })),
});

const bunshn = {
  // Runs in a dry run too: that is how the workflow learns the version to build.
  verifyRelease(_, { env, nextRelease: { version } }) {
    if (env.BUILT_VERSION && env.BUILT_VERSION !== version)
      throw new Error(`Built ${env.BUILT_VERSION}, but the next release is ${version}`);
    if (env.GITHUB_OUTPUT) appendFileSync(env.GITHUB_OUTPUT, `${product}=${version}\n`);
  },
  generateNotes(_, { nextRelease: { version } }) {
    const download = `${repo}/releases/download/${TAG[product]}${version}`;
    const link = (text, file) => `[${text}](${download}/${file})`;
    const desktop = (text, end) => link(text, `bunshn-${version}-${end}`);
    const downloads = mobile
      ? `**${link("Android app (arm64 APK)", `bunshn-mobile-${version}-arm64.apk`)}**`
      : `**${desktop("Windows installer", "windows-x86_64-setup.exe")}** · **${desktop("Linux .deb", "linux-x86_64.deb")}** · Archives: ${desktop("Windows zip", "windows-x86_64.zip")}, ${desktop("Linux tar.gz", "linux-x86_64.tar.gz")} · [How to install](${repo}#install)`;
    return `${downloads}\n\nSpeaks protocol ${protocolAt("HEAD")}; phone, desktop and server need the same one.`;
  },
};

// GitHub's "latest" is what installed desktops and the install scripts read: never a phone release.
// The plugin marks every release from main as latest, so it is told this is not main.
const publisher = mobile
  ? {
      ...github,
      publish: (config, context) =>
        github.publish(
          config,
          context.branch.name === "main"
            ? { ...context, branch: { ...context.branch, main: false, prerelease: false } }
            : context,
        ),
    }
  : { ...github };

export default {
  repositoryUrl: `${repo}.git`,
  tagFormat: TAG[product] + "${version}",
  // The same for both products: semantic-release reads channel notes per commit, and both tags can
  // be on one.
  branches: ["main", { name: "dev", prerelease: true }],
  plugins: [
    [
      {
        async analyzeCommits(config, context) {
          const type = await analyzer.analyzeCommits(config, mine(context));
          const last = context.lastRelease.gitHead;
          return last ? bump(type, protocolAt(last), protocolAt("HEAD")) : type;
        },
      },
      // While Bunshn is 0.x a breaking change is a minor release; drop this rule for 1.0.0.
      { ...preset, releaseRules: [{ breaking: true, release: "minor" }] },
    ],
    bunshn,
    [{ generateNotes: (config, context) => notes.generateNotes(config, shown(mine(context))) }, preset],
    [
      publisher,
      // No comments or labels on issues and PRs: the token may not write there.
      {
        assets: mobile
          ? ["bunshn-mobile-*.apk"]
          : ["bunshn-*.zip", "bunshn-*.tar.gz", "bunshn-*-setup.exe", "bunshn-*.deb", "bunshn-*-update.txt", "bunshn-*-update.txt.sig"],
        successComment: false,
        failComment: false,
        failTitle: false,
        releasedLabels: false,
      },
    ],
  ],
};
