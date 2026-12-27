// Signs the list of a release's files, so that Bunshn can check an update (docs/RELEASING.md,
// "Update key"). Plain Node, no packages: it holds the private key.
//   node sign.mjs new-key FILE            makes a key: the private half in FILE, prints the public one
//   UPDATE_KEY=... node sign.mjs VERSION  writes bunshn-VERSION-update.txt for the files in this folder,
//                                         and beside it .sig, the same key's signature of that file
//                                         for `ssh-keygen` (scripts/install.sh and install.ps1)
//   UPDATE_KEY=... node sign.mjs VERSION macos  the same for the files for macOS alone, as
//                                         bunshn-VERSION-macos-update.txt: they come later, or not at all
import { createHash, createPrivateKey, createPublicKey, generateKeyPairSync, sign } from "node:crypto";
import { readdirSync, readFileSync, writeFileSync } from "node:fs";

const [what, file] = process.argv.slice(2); // or a version, and `macos`
const publicHex = (key) =>
  Buffer.from(createPublicKey(key).export({ format: "jwk" }).x, "base64url").toString("hex");

// OpenSSH's PROTOCOL.sshsig. What the key signs here begins with "SSHSIG", and in an update list with
// "bunshn VERSION", so neither signature can stand for the other.
const u32 = (n) => Buffer.from([n >>> 24, n >>> 16, n >>> 8, n]);
const string = (data) => Buffer.concat([u32(Buffer.byteLength(data)), Buffer.from(data)]);
function sshSignature(data, key) {
  const magic = Buffer.from("SSHSIG");
  const about = Buffer.concat([string("bunshn-update"), string(""), string("sha512")]);
  const signature = sign(null, Buffer.concat([magic, about, string(createHash("sha512").update(data).digest())]), key);
  const publicKey = Buffer.concat([string("ssh-ed25519"), string(Buffer.from(publicHex(key), "hex"))]);
  const blob = [magic, u32(1), string(publicKey), about, string(Buffer.concat([string("ssh-ed25519"), string(signature)]))];
  const lines = Buffer.concat(blob).toString("base64").match(/.{1,70}/g);
  return ["-----BEGIN SSH SIGNATURE-----", ...lines, "-----END SSH SIGNATURE-----", ""].join("\n");
}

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

  if (file !== undefined && file !== "macos") throw new Error(`no list for ${file}`);
  const start = file ? `bunshn-${what}-macos` : `bunshn-${what}`;
  const files = readdirSync(".").filter((f) => f.startsWith(`${start}-`) && !/-update\.txt(\.sig)?$/.test(f));
  if (!files.length) throw new Error(`no files ${start}-* here`);
  const lines = files.sort().map((f) => {
    const data = readFileSync(f);
    return `${createHash("sha256").update(data).digest("hex")} ${data.length} ${f}\n`;
  });
  // What a server tells a client before it updates. Releases before this line read over it.
  const source = readFileSync(process.env.PROTOCOL_SOURCE ?? new URL("../../crates/bunshn-protocol/src/lib.rs", import.meta.url), "utf8");
  const protocol = /^pub const PROTOCOL_VERSION: u32 = (\d+);/m.exec(source)?.[1];
  if (!protocol) throw new Error("no PROTOCOL_VERSION");
  const body = `bunshn ${what}\nprotocol ${protocol}\n${lines.join("")}`;
  const list = `${sign(null, Buffer.from(body), key).toString("hex")}\n${body}`;
  writeFileSync(`${start}-update.txt`, list);
  writeFileSync(`${start}-update.txt.sig`, sshSignature(list, key));
  console.log(body);
}
