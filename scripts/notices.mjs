// Collects the licence texts of everything that is in the server's program.
//
//   node scripts/notices.mjs <folder>
//
// Writes into the folder what comes with each archive and image of a release:
// THIRD-PARTY.txt for Rust and npm packages, and RUST-STANDARD-LIBRARY.html for
// Rust's standard library. It uses the functions of the desktop app's list
// (apps/desktop/release/notices.mjs).
//
// Needs `make signing-ui console`, cargo-about and the downloaded crates (`cargo fetch --locked`). Exit code
// 0, or 1 with one line per problem, and then there is neither file.

import { readFileSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { attempt, isMain, report } from "../apps/desktop/release/lib/cli.mjs";
import {
  checkText, npmPackages, makeNotices, readRustVersion, readStandardLibrary, readText, run, runCargoAbout, rustPackages,
} from "../apps/desktop/release/notices.mjs";

const REPOSITORY = fileURLToPath(new URL("../", import.meta.url));
const SERVER = join(REPOSITORY, "apps/signxline");
const COPIED = fileURLToPath(new URL("licence-texts/", import.meta.url));

// The texts in `licence-texts`, for crates that come without one, and texts about
// code of others that isn't in the program. Both as in the desktop app's list.
const COPIED_TEXTS = [
  {
    crates: ["alloc-stdlib"],
    file: "alloc-stdlib.txt",
    source:
      "https://github.com/dropbox/rust-alloc-no-stdlib/blob/0a81fd6928ea3b33c8cd484aa4575d50ffb98012/LICENSE",
  },
];
const LEFT_OUT = [];

const introduce = (rustVersion) => `Licences of the signxline server

signxline is licensed under the Apache License, Version 2.0. That is
the first text below.

The program contains the packages that are named below, each above its
licence texts and notices. A text that several packages share is there
once.

The source code of each package is public, at this address with the
name and the version from below:
https://crates.io/crates/<name>/<version>
For the signing page and console npm packages:
https://www.npmjs.com/package/<name>/v/<version>

The program also contains the standard library of Rust ${rustVersion}.
Its notices are in the file RUST-STANDARD-LIBRARY.html beside this one.
`;

// What cargo-about found, without the crates of this repository: signxline's own
// licence covers them.
export function withoutOwn({ crates, licenses }) {
  const isOwn = ({ name, source }) => !source && /^signxline(-|$)/.test(name);
  return {
    crates: crates.filter(({ package: crate }) => !isOwn(crate)),
    licenses: licenses.map((licence) => ({
      ...licence,
      used_by: licence.used_by.filter(({ crate }) => !isOwn(crate)),
    })),
  };
}

// The names of the contract are in the program. NOTICE has their licence, which the
// contract begins with, as comments.
export function checkContractNotice(notice, contract) {
  const words = (text) => text.split(/\s+/).filter(Boolean).join(" ");
  const lines = contract.split(/\r?\n/);
  const end = lines.findIndex((line) => !line.startsWith("#"));
  const licence = words(lines.slice(0, end).map((line) => line.slice(1)).join("\n"));
  if (licence === "") {
    throw new Error("api/esignature.yaml begins with no licence");
  }
  if (!words(notice).includes(licence)) {
    throw new Error("NOTICE doesn't have the licence that api/esignature.yaml begins with");
  }
}

// Our own module that both pages share, as they name it.
const SHARED = "../page-layout/index.ts";

export function signingPackages(problems, root = join(REPOSITORY, "apps/signing-ui")) {
  let modules;
  try {
    modules = JSON.parse(readFileSync(join(root, "page-modules.json"), "utf8"));
  } catch (error) {
    if (error.code === "ENOENT") throw new Error("The signing page module list is missing. Run `make signing-ui` first.");
    throw error;
  }
  // These modules have no files of their own. Read their providers’ notices.
  // Unknown virtual modules still stop the release.
  const helpers = new Map([
    ["\0plugin-vue:export-helper", "node_modules/@vitejs/plugin-vue/package.json"],
    ["\0vite/preload-helper.js", "node_modules/vite/package.json"],
  ]);
  const files = Array.isArray(modules) ? modules.filter(id => id !== SHARED).map(id => helpers.get(id) ?? id) : modules;
  return npmPackages(problems, files, root);
}

function main(args) {
  if (args.length !== 1 || args[0].startsWith("-")) {
    console.error("usage: node scripts/notices.mjs <folder>");
    return 1;
  }
  const [notices, standard] = ["THIRD-PARTY.txt", "RUST-STANDARD-LIBRARY.html"].map((name) => join(args[0], name));
  rmSync(notices, { force: true });
  rmSync(standard, { force: true });
  const problems = [];
  const npm = attempt(problems, "signing page", () => signingPackages(problems));
  const consolePackages = attempt(problems, "console", () => signingPackages(problems, join(REPOSITORY, "apps/console")));
  if (problems.length) return report(problems);
  for (const pkg of consolePackages) {
    if (!npm.some(other => other.name === pkg.name && other.version === pkg.version)) npm.push(pkg);
  }
  const rustc = (...how) => run(process.env.RUSTC || "rustc", how, REPOSITORY);
  const packages = attempt(problems, "cargo about", () => {
    const table = { table: COPIED_TEXTS, folder: COPIED, leftOut: LEFT_OUT };
    return rustPackages(problems, withoutOwn(runCargoAbout(SERVER)), table);
  });
  const rustVersion = attempt(problems, "rustc", () => readRustVersion(rustc("--version")));
  const library = attempt(problems, "Rust's standard library", () =>
    readStandardLibrary(rustc("--print", "sysroot").replace(/\r?\n$/, "")),
  );
  const licence = attempt(problems, "signxline", () => {
    const text = readText(REPOSITORY, "LICENSE");
    checkText(text);
    return text;
  });
  attempt(problems, "the contract", () =>
    checkContractNotice(readText(REPOSITORY, "NOTICE"), readText(REPOSITORY, "api/esignature.yaml")),
  );
  if (problems.length === 0) {
    mkdirSync(args[0], { recursive: true });
    writeFileSync(notices, makeNotices({ licence, rustVersion, packages: [...packages, ...npm], introduction: introduce(rustVersion) }));
    writeFileSync(standard, library);
    console.log(`licence texts written: ${packages.length} crates and ${npm.length} npm packages`);
  }
  return report(problems);
}

if (isMain(import.meta.url)) {
  process.exitCode = main(process.argv.slice(2));
}
