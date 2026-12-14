// Checks every npm package in a lock file: that the lock file records
// registry.npmjs.org as its source and a sha512 integrity, and that its licence is
// in the list in CLEAN_ROOM.md, "Third-party licences". For Rust, deny.toml does
// both. ALLOWED is the `allow` list of deny.toml; a test keeps the two equal.
//
//   node release/npm-licences.mjs <package-lock.json>
//
// Exit code 0, or 1 with one line per rejected package. Whatever can't be read
// is rejected, never skipped.

import { readFileSync, realpathSync } from "node:fs";
import { pathToFileURL } from "node:url";

export const ALLOWED = new Set([
  "Apache-2.0",
  "Apache-2.0 WITH LLVM-exception",
  "MIT",
  "BSD-2-Clause",
  "BSD-3-Clause",
  "ISC",
  "Zlib",
  "0BSD",
  "NCSA",
  "Unicode-3.0",
  "CC0-1.0",
  "CDLA-Permissive-2.0",
  "W3C",
  "APAFML",
  "MPL-2.0",
]);

const OPERATORS = new Set(["AND", "OR", "WITH"]);

// The one place packages may come from, and the hash npm writes for them.
const REGISTRY = "https://registry.npmjs.org/";
// A sha512 hash is 64 bytes: 86 characters of base64 and "==".
const SHA512 = /^sha512-[A-Za-z0-9+/]{86}==$/;

// Whether an SPDX licence expression can be met with listed licences alone.
// Throws if it isn't an expression. It is always read to its end, so that an
// allowed first part doesn't hide an unreadable rest.
export function isAllowed(expression) {
  const tokens = expression.match(/[()]|[^\s()]+/g) ?? [];
  let next = 0;

  function identifier() {
    const token = tokens[next++];
    if (token === undefined || OPERATORS.has(token) || !/^[A-Za-z0-9.-]+\+?$/.test(token)) {
      throw new Error("not an SPDX expression");
    }
    return token;
  }

  function term() {
    if (tokens[next] === "(") {
      next++;
      const allowed = either();
      if (tokens[next++] !== ")") {
        throw new Error("not an SPDX expression");
      }
      return allowed;
    }
    const licence = identifier();
    if (tokens[next] === "WITH") {
      next++;
      // Only a licence and exception listed together, as deny.toml has them.
      return ALLOWED.has(`${licence} WITH ${identifier()}`);
    }
    return ALLOWED.has(licence);
  }

  // AND binds tighter than OR.
  function both() {
    let allowed = term();
    while (tokens[next] === "AND") {
      next++;
      const right = term();
      allowed = allowed && right;
    }
    return allowed;
  }

  function either() {
    let allowed = both();
    while (tokens[next] === "OR") {
      next++;
      const right = both();
      allowed = allowed || right;
    }
    return allowed;
  }

  const allowed = either();
  if (next !== tokens.length) {
    throw new Error("not an SPDX expression");
  }
  return allowed;
}

function isObject(value) {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

// Why a package is rejected, or null if it is fine.
function problem(entry) {
  if (!isObject(entry)) {
    return "the entry is not an object";
  }
  if (entry.link) {
    return "a link, so its licence isn't in this file";
  }
  // The source comes first, so a package from elsewhere is rejected for that.
  const resolved = entry.resolved;
  if (resolved === undefined) {
    return "no resolved address";
  }
  if (typeof resolved !== "string" || !resolved.startsWith(REGISTRY)) {
    return `not from registry.npmjs.org: ${JSON.stringify(resolved)}`;
  }
  const integrity = entry.integrity;
  if (integrity === undefined) {
    return "no sha512 integrity";
  }
  if (typeof integrity !== "string" || !SHA512.test(integrity)) {
    return `integrity is not sha512: ${JSON.stringify(integrity)}`;
  }
  const licence = entry.license;
  if (licence === undefined) {
    return "no licence (npm 9 doesn't write licences to the lock file)";
  }
  if (typeof licence !== "string") {
    return `the licence is not a string: ${JSON.stringify(licence)}`;
  }
  try {
    return isAllowed(licence) ? null : `licence not in the list: ${licence}`;
  } catch {
    return `not a licence expression: ${JSON.stringify(licence)}`;
  }
}

// Takes the text of a lock file. Returns how many packages were checked, and
// the path, version and reason of each rejected one. Throws if the file isn't a
// lock file with packages in it.
export function checkLockFile(text) {
  const lock = JSON.parse(text);
  if (!isObject(lock) || lock.lockfileVersion !== 3) {
    throw new Error("not a lock file of version 3");
  }
  if (!isObject(lock.packages)) {
    throw new Error("the lock file has no packages");
  }
  // The key "" is the app itself.
  const packages = Object.entries(lock.packages).filter(([path]) => path !== "");
  if (packages.length === 0) {
    throw new Error("the lock file has no packages");
  }
  const rejected = [];
  for (const [path, entry] of packages) {
    const reason = problem(entry);
    if (reason !== null) {
      rejected.push({ path, version: entry?.version ?? "no version", reason });
    }
  }
  return { checked: packages.length, rejected };
}

function main(args) {
  if (args.length !== 1) {
    console.error("usage: node release/npm-licences.mjs <package-lock.json>");
    return 1;
  }
  let result;
  try {
    result = checkLockFile(readFileSync(args[0], "utf8"));
  } catch (error) {
    console.error(`${args[0]}: ${error.message}`);
    return 1;
  }
  for (const { path, version, reason } of result.rejected) {
    // One line each, whatever the lock file has in its texts.
    console.error(`${path} ${version}: ${reason}`.replace(/\p{Cc}+/gu, " "));
  }
  if (result.rejected.length > 0) {
    return 1;
  }
  console.log(`npm licences ok: ${result.checked} packages`);
  return 0;
}

// Only when started directly, not when a test imports it.
if (process.argv[1] && import.meta.url === pathToFileURL(realpathSync(process.argv[1])).href) {
  process.exitCode = main(process.argv.slice(2));
}
