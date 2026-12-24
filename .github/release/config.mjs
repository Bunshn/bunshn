// Which commits make a release, and what its page says (docs/RELEASING.md).
import { appendFileSync } from "node:fs";
// Imported, because semantic-release looks for a plugin it only has the name of in the working folder.
import * as analyzer from "@semantic-release/commit-analyzer";
import * as github from "@semantic-release/github";
import * as notes from "@semantic-release/release-notes-generator";

const preset = { preset: "conventionalcommits" };
const repo = "https://github.com/Bunshn/bunshn";

const bunshn = {
  // Runs in a dry run too: that is how the workflow learns the version to build.
  verifyRelease(_, { env, nextRelease: { version } }) {
    if (env.BUILT_VERSION && env.BUILT_VERSION !== version)
      throw new Error(`Built ${env.BUILT_VERSION}, but the next release is ${version}`);
    if (env.GITHUB_OUTPUT) appendFileSync(env.GITHUB_OUTPUT, `version=${version}\n`);
  },
  generateNotes(_, { nextRelease: { version } }) {
    const file = `${repo}/releases/download/v${version}/bunshn-${version}`;
    const link = (text, end) => `[${text}](${file}-${end})`;
    return `**${link("Windows installer", "windows-x86_64-setup.exe")}** · **${link("Linux .deb", "linux-x86_64.deb")}** · Archives: ${link("Windows zip", "windows-x86_64.zip")}, ${link("Linux tar.gz", "linux-x86_64.tar.gz")} · [How to install](${repo}#install)`;
  },
};

export default {
  repositoryUrl: `${repo}.git`,
  branches: ["main", { name: "dev", prerelease: true }],
  plugins: [
    // While Bunshn is 0.x a breaking change is a minor release; drop this rule for 1.0.0.
    [{ ...analyzer }, { ...preset, releaseRules: [{ breaking: true, release: "minor" }] }],
    bunshn,
    [{ ...notes }, preset],
    [
      { ...github },
      // No comments or labels on issues and PRs: the token may not write there.
      { assets: ["bunshn-*.zip", "bunshn-*.tar.gz", "bunshn-*-setup.exe", "bunshn-*.deb", "bunshn-*-update.txt"], successComment: false, failComment: false, failTitle: false, releasedLabels: false },
    ],
  ],
};
