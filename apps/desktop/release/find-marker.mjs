// Looks for the text that only a build for the update test has in it (spec §8).
//
//   node release/find-marker.mjs --expect present|absent <file>...
//
// `absent` is for a release. `present` is for the build of the update test: without it, a
// search that finds nothing at all would look like a good release. Give it the installed
// executable and not the package, where the text is compressed. Exit code 0, or 1 with one
// line per problem.

import { closeSync, openSync, readSync, statSync } from "node:fs";

import { attempt, isMain, oneLine, readOptions, report } from "./lib/cli.mjs";

// The same as in `update.rs`, and a test compares them. Put together here, so that this
// file doesn't have the text, and a search of the whole folder finds the app's code only.
export const MARKER = ["signxline", "update", "test", "mode"].join("-");

// How many bytes are read at once.
const PIECE = 1024 * 1024;

// Whether the text is anywhere in the file. Throws if there is nothing to search.
export function hasMarker(path, piece = PIECE) {
  if (!statSync(path).isFile()) {
    throw new Error("not a regular file");
  }
  // The end of each piece is kept in front of the next one, because the text can start in
  // one and end in the other.
  const most = MARKER.length - 1;
  const buffer = Buffer.alloc(most + piece);
  let kept = 0;
  let isEmpty = true;
  const file = openSync(path, "r");
  try {
    for (;;) {
      const count = readSync(file, buffer, kept, piece, null);
      if (count === 0) {
        break;
      }
      isEmpty = false;
      const end = kept + count;
      // Not in what an earlier piece has left behind.
      if (buffer.subarray(0, end).includes(MARKER)) {
        return true;
      }
      kept = Math.min(end, most);
      buffer.copyWithin(0, end - kept, end);
    }
  } finally {
    closeSync(file);
  }
  if (isEmpty) {
    throw new Error("the file is empty");
  }
  return false;
}

function main(args) {
  const given = readOptions(args, ["expect"], true);
  const expect = given?.options.expect;
  if (!["present", "absent"].includes(expect) || given.files.length === 0) {
    console.error("usage: node release/find-marker.mjs --expect present|absent <file>...");
    return 1;
  }
  const problems = [];
  for (const file of given.files) {
    attempt(problems, file, () => {
      const found = hasMarker(file) ? "present" : "absent";
      if (found !== expect) {
        throw new Error(`the marker of the update test is ${found}, and it must be ${expect}`);
      }
      console.log(`marker ${found}, as expected: ${oneLine(file)}`);
    });
  }
  return report(problems);
}

if (isMain(import.meta.url)) {
  process.exitCode = main(process.argv.slice(2));
}
