// Checks the update signatures of files, as the app does before it installs one.
//
//   node release/verify.mjs --pubkey <string> --version <v> <file>...
//
// The signature of each file is in `<file>.sig`. Exit code 0, or 1 with one line
// per bad file. All files are checked, also after a bad one.

import { readFileSync } from "node:fs";

import { attempt, isMain, oneLine, readOptions, report } from "./lib/cli.mjs";
import { decodePublicKey, decodeSignature, verifySignature } from "./lib/minisign.mjs";
import { isVersion } from "./lib/version.mjs";

// Takes a key from `decodePublicKey`. Throws unless the file was signed with it
// for this version.
export function verifyFile(path, { publicKey, version }) {
  const signature = decodeSignature(readFileSync(`${path}.sig`, "utf8"));
  verifySignature({ publicKey, signature, data: readFileSync(path), version });
}

function main(args) {
  const given = readOptions(args, ["pubkey", "version"], true);
  const { pubkey, version } = given?.options ?? {};
  if (pubkey === undefined || version === undefined || given.files.length === 0) {
    console.error("usage: node release/verify.mjs --pubkey <string> --version <v> <file>...");
    return 1;
  }
  const problems = [];
  const publicKey = attempt(problems, "--pubkey", () => decodePublicKey(pubkey));
  if (!isVersion(version)) {
    problems.push(`--version: not a version: ${version}`);
  }
  if (problems.length > 0) {
    return report(problems);
  }
  for (const file of given.files) {
    attempt(problems, file, () => {
      verifyFile(file, { publicKey, version });
      console.log(`ok: ${oneLine(file)}`);
    });
  }
  return report(problems);
}

if (isMain(import.meta.url)) {
  process.exitCode = main(process.argv.slice(2));
}
