// Signs the list of a release's files, so that Bunshn can check an update (docs/RELEASING.md,
// "Update key"). Plain Node, no packages: it holds the private key.
//   node sign.mjs new-key FILE            makes a key: the private half in FILE, prints the public one
//   UPDATE_KEY=... node sign.mjs VERSION  writes bunshn-VERSION-update.txt for the files in this folder
import { createHash, createPrivateKey, createPublicKey, generateKeyPairSync, sign } from "node:crypto";
import { readdirSync, readFileSync, writeFileSync } from "node:fs";

const [what, file] = process.argv.slice(2);
const publicHex = (key) =>
  Buffer.from(createPublicKey(key).export({ format: "jwk" }).x, "base64url").toString("hex");

if (what === "new-key") {
  const { privateKey } = generateKeyPairSync("ed25519");
  // Never over a key that is there.
  writeFileSync(file, privateKey.export({ type: "pkcs8", format: "pem" }), { flag: "wx", mode: 0o600 });
  console.log(publicHex(privateKey));
} else {
  const known = readFileSync(process.env.UPDATE_KEYS ?? new URL("../../crates/bunshn-update/update-keys.txt", import.meta.url), "utf8")
    .split("\n")
    .map((l) => l.trim())
    .filter((l) => l && !l.startsWith("#"));
  if (!known.length) {
    console.log("::warning::update-keys.txt has no key: this release is not signed, and no Bunshn updates to it");
    process.exit();
  }
  if (!process.env.UPDATE_KEY) throw new Error("update-keys.txt has a key, but there is no UPDATE_KEY secret");
  const key = createPrivateKey(process.env.UPDATE_KEY);
  if (!known.includes(publicHex(key))) throw new Error("UPDATE_KEY does not belong to a key in update-keys.txt");

  const files = readdirSync(".").filter((f) => f.startsWith(`bunshn-${what}-`) && !f.endsWith("-update.txt"));
  if (!files.length) throw new Error(`no files of ${what} here`);
  const lines = files.sort().map((f) => {
    const data = readFileSync(f);
    return `${createHash("sha256").update(data).digest("hex")} ${data.length} ${f}\n`;
  });
  // What a server tells a client before it updates. Releases before this line read over it.
  const source = readFileSync(process.env.PROTOCOL_SOURCE ?? new URL("../../crates/bunshn-protocol/src/lib.rs", import.meta.url), "utf8");
  const protocol = /^pub const PROTOCOL_VERSION: u32 = (\d+);/m.exec(source)?.[1];
  if (!protocol) throw new Error("no PROTOCOL_VERSION");
  const body = `bunshn ${what}\nprotocol ${protocol}\n${lines.join("")}`;
  writeFileSync(`bunshn-${what}-update.txt`, `${sign(null, Buffer.from(body), key).toString("hex")}\n${body}`);
  console.log(body);
}
