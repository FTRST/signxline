// Checks that a tag is `desktop-v` plus the app's version in Cargo.toml.
//
//   node release/check-tag.mjs <tag>
//
// Prints the version alone, because the release workflow goes on with it. Exit
// code 0, or 1 with the reason.

import { readFileSync } from "node:fs";

import { attempt, isMain, report } from "./lib/cli.mjs";
import { packageVersion } from "./lib/version.mjs";

// Takes the text of the Cargo.toml. Returns the version, or throws.
export function checkTag(tag, cargoToml) {
  const version = packageVersion(cargoToml);
  const expected = `desktop-v${version}`;
  if (tag !== expected) {
    throw new Error(`the tag is ${JSON.stringify(tag)}, expected ${expected}`);
  }
  return version;
}

function main(args) {
  if (args.length !== 1) {
    console.error("usage: node release/check-tag.mjs <tag>");
    return 1;
  }
  const problems = [];
  attempt(problems, "check-tag", () => {
    const cargoToml = new URL("../src-tauri/Cargo.toml", import.meta.url);
    console.log(checkTag(args[0], readFileSync(cargoToml, "utf8")));
  });
  return report(problems);
}

if (isMain(import.meta.url)) {
  process.exitCode = main(process.argv.slice(2));
}
