// Checks that a folder has exactly the files that another job made.
//
//   node release/check-files.mjs <folder> <name> <sha256> [<name> <sha256>]...
//
// The release workflow hands files from job to job, and any job could replace them. The
// hashes come another way, as outputs of the job that made the files. Exit code 0, or 1 with
// one line per problem.

import { createHash } from "node:crypto";
import { lstatSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

import { attempt, isMain, readOptions, report } from "./lib/cli.mjs";

function checkFile(path, hash) {
  // GitHub gives an empty text for an output that doesn't exist.
  if (!/^[0-9a-f]{64}$/.test(hash)) {
    throw new Error(`the expected SHA-256 is not one: ${JSON.stringify(hash)}`);
  }
  if (!lstatSync(path).isFile()) {
    throw new Error("not a regular file");
  }
  const found = createHash("sha256").update(readFileSync(path)).digest("hex");
  if (found !== hash) {
    throw new Error(`the SHA-256 is ${found}, expected ${hash}`);
  }
}

// Takes the hashes by the names of the files. Returns the problems.
export function checkFiles(dir, hashes) {
  const problems = [];
  attempt(problems, dir, () => {
    for (const name of readdirSync(dir).filter((name) => !hashes.has(name))) {
      problems.push(`${name}: must not be in ${dir}`);
    }
  });
  if (problems.length > 0) {
    return problems;
  }
  for (const [name, hash] of hashes) {
    attempt(problems, name, () => checkFile(join(dir, name), hash));
  }
  return problems;
}

function main(args) {
  const [dir = "", ...rest] = readOptions(args, [], true)?.files ?? [];
  const names = rest.filter((_, index) => index % 2 === 0);
  const hashes = new Map(names.map((name, index) => [name, rest[2 * index + 1]]));
  const isName = (name) => /^\w[\w.-]*$/.test(name);
  if (
    dir === "" ||
    names.length === 0 ||
    rest.length % 2 !== 0 ||
    hashes.size !== names.length ||
    !names.every(isName)
  ) {
    console.error("usage: node release/check-files.mjs <folder> <name> <sha256> [...]");
    return 1;
  }
  const problems = checkFiles(dir, hashes);
  if (problems.length === 0) {
    console.log(`files ok: ${names.join(", ")}`);
  }
  return report(problems);
}

if (isMain(import.meta.url)) {
  process.exitCode = main(process.argv.slice(2));
}
