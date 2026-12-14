// What the release scripts have in common as commands.

import { realpathSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

// Whether this script was started directly. It isn't when a test imports it.
// Each side can be a symbolic link, depending on Node's options. A check that
// wrongly takes itself for imported does nothing, and that looks like success.
export function isMain(importMetaUrl) {
  const started = process.argv[1];
  return Boolean(started) && realpathSync(fileURLToPath(importMetaUrl)) === realpathSync(started);
}

// So that a text from a file can't write lines of its own.
export function oneLine(text) {
  return text.replace(/\p{Cc}+/gu, " ");
}

// The options, each with one value, and the files after them. Null if the
// arguments are wrong. Node would take the last value of an option that is there
// twice.
export function readOptions(args, names, allowPositionals = false) {
  const options = Object.fromEntries(
    names.map((name) => [name, { type: "string", multiple: true }]),
  );
  let parsed;
  try {
    parsed = parseArgs({ args, options, allowPositionals, strict: true });
  } catch {
    return null;
  }
  const given = Object.entries(parsed.values);
  if (given.some(([, values]) => values.length !== 1)) {
    return null;
  }
  return {
    options: Object.fromEntries(given.map(([name, [value]]) => [name, value])),
    files: parsed.positionals,
  };
}

// What `read` returns. If it throws, that is added to the problems.
export function attempt(problems, subject, read) {
  try {
    return read();
  } catch (error) {
    problems.push(`${subject}: ${error.message}`);
    return undefined;
  }
}

// Prints the problems, one line each, and returns the exit code.
export function report(problems) {
  for (const problem of problems) {
    console.error(oneLine(problem));
  }
  return problems.length > 0 ? 1 : 0;
}
