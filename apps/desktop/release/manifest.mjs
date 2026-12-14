// Makes `latest.json`, which the app reads to find an update, and `SHA256SUMS`.
// Or checks that a `latest.json` is what the files of the release give.
//
//   node release/manifest.mjs --version <v> --notes <file> --base-url <url> --dir <dir>
//   node release/manifest.mjs --check <latest.json> --version <v> --base-url <url> --dir <dir>
//
// `<dir>` has the files of the release. Exit code 0, or 1 with one line per
// problem. The signatures are only read here. `verify.mjs` checks them.

import { createHash } from "node:crypto";
import {
  closeSync,
  lstatSync,
  openSync,
  readFileSync,
  readSync,
  writeFileSync,
} from "node:fs";
import { join } from "node:path";

import { attempt, isMain, readOptions, report } from "./lib/cli.mjs";
import { decodeUtf8, isObject } from "./lib/data.mjs";
import { decodeSignature } from "./lib/minisign.mjs";
import { isVersion } from "./lib/version.mjs";

// The app never downloads the `.dmg`, so that one has no update signature.
const SIGNED = ["app", "exe", "deb"];
const ALL = ["dmg", ...SIGNED];

// The app stops a larger download. The same number is in `update.rs`, and a test
// compares them. Raising both lets a larger release through at once, but the apps in
// use still have the old number and would refuse it. So release the higher number
// first, in an app that is still small enough for the old one.
export const MAX_BYTES = 300_000_000;

// The names of the files. The bundler chooses them, except for `app`, which
// `pack-macos.sh` makes.
export function releaseFiles(version) {
  return {
    dmg: `signxline_${version}_universal.dmg`,
    app: `signxline_${version}_universal.app.tar.gz`,
    exe: `signxline_${version}_x64-setup.exe`,
    deb: `signxline_${version}_amd64.deb`,
  };
}

// The address without a `/` at its end.
function readBaseUrl(text) {
  if (!URL.canParse(text)) {
    throw new Error("not an address");
  }
  const url = new URL(text);
  if (url.protocol !== "https:") {
    throw new Error("the address doesn't start with https:");
  }
  if (url.username !== "" || url.password !== "") {
    throw new Error("the address has a user or a password");
  }
  // An empty query or fragment counts too.
  if (text.includes("?") || text.includes("#")) {
    throw new Error("the address has a query or a fragment");
  }
  // `URL` repairs a lot, for example spaces, and the text goes into the file.
  // It adds the `/` after a host itself.
  const base = text.replace(/\/$/, "");
  if ((url.href !== text && url.href !== `${text}/`) || base.endsWith("/")) {
    throw new Error("the address is not in its plain form");
  }
  return base;
}

// What each kind of file has at its start, or this many bytes before its end. A signature
// says nothing about the kind. So the `.deb` with its own signature, under the name of the
// installer, would pass every other check, and no app on Windows could update.
const MARKS = {
  dmg: { beforeEnd: 512, bytes: Buffer.from("koly"), what: "a disk image" },
  app: { bytes: Buffer.from([0x1f, 0x8b, 0x08]), what: "a gzip file" },
  exe: { bytes: Buffer.from("MZ"), what: "a program for Windows" },
  deb: { bytes: Buffer.from("!<arch>\ndebian-binary"), what: "a Debian package" },
};

function checkMark(path, size, { beforeEnd, bytes, what }) {
  const position = beforeEnd === undefined ? 0 : size - beforeEnd;
  const found = Buffer.alloc(bytes.length);
  if (position >= 0) {
    const file = openSync(path, "r");
    try {
      readSync(file, found, 0, found.length, position);
    } finally {
      closeSync(file);
    }
  }
  if (!found.equals(bytes)) {
    throw new Error(`the content is not that of ${what}`);
  }
}

function checkFile(path, { most = Infinity, mark } = {}) {
  const stat = lstatSync(path);
  if (!stat.isFile()) {
    throw new Error("not a regular file");
  }
  if (stat.size === 0) {
    throw new Error("the file is empty");
  }
  if (stat.size > most) {
    throw new Error(`the file has ${stat.size} bytes, and the app takes at most ${most}`);
  }
  if (mark !== undefined) {
    checkMark(path, stat.size, mark);
  }
}

// Looks at the files of these kinds and at all signatures. Returns the problems,
// the names, and a function that makes the text of `latest.json`. That one may
// only be called if there is no problem.
function readRelease({ version, "base-url": baseUrl, dir }, kinds) {
  // Before anything else, because it is in the names.
  if (!isVersion(version)) {
    return { problems: [`--version: not a version: ${version}`] };
  }
  const problems = [];
  const files = releaseFiles(version);
  const base = attempt(problems, "--base-url", () => readBaseUrl(baseUrl));
  for (const kind of kinds) {
    const most = SIGNED.includes(kind) ? MAX_BYTES : Infinity;
    const rules = { most, mark: MARKS[kind] };
    attempt(problems, files[kind], () => checkFile(join(dir, files[kind]), rules));
  }
  const signatures = {};
  for (const kind of SIGNED) {
    const name = `${files[kind]}.sig`;
    attempt(problems, name, () => {
      checkFile(join(dir, name));
      const text = readFileSync(join(dir, name), "utf8");
      decodeSignature(text);
      signatures[kind] = text;
    });
  }

  const entry = (kind) => ({ signature: signatures[kind], url: `${base}/${files[kind]}` });
  const manifestText = (notes, date) => {
    const manifest = {
      version,
      notes,
      pub_date: date,
      platforms: {
        // One app for both.
        "darwin-aarch64": entry("app"),
        "darwin-x86_64": entry("app"),
        "windows-x86_64": entry("exe"),
        "linux-x86_64": entry("deb"),
      },
    };
    return `${JSON.stringify(manifest, null, 2)}\n`;
  };
  return { problems, files, manifestText };
}

// The text of `SHA256SUMS`.
function sumsText(dir, files) {
  const lines = ALL.map((kind) => {
    const hash = createHash("sha256").update(readFileSync(join(dir, files[kind])));
    return `${hash.digest("hex")}  ${files[kind]}\n`;
  });
  return lines.join("");
}

// Writes the two files, or nothing if there is a problem. Returns the problems.
function make(options) {
  const { dir } = options;
  const { problems, files, manifestText } = readRelease(options, ALL);
  const notes = attempt(problems, options.notes, () => decodeUtf8(readFileSync(options.notes)));
  if (problems.length > 0) {
    return problems;
  }
  attempt(problems, dir, () => {
    const manifest = manifestText(notes, new Date().toISOString());
    const sums = sumsText(dir, files);
    writeFileSync(join(dir, "latest.json"), manifest);
    writeFileSync(join(dir, "SHA256SUMS"), sums);
  });
  return problems;
}

// Whether `toISOString` writes it that way. For years that don't have four digits
// it writes a form that the app can't read, and then no platform finds updates.
function isDate(value) {
  return (
    typeof value === "string" &&
    /^\d{4}-/.test(value) &&
    !Number.isNaN(Date.parse(value)) &&
    new Date(value).toISOString() === value
  );
}

// Throws at the first line that isn't the expected one.
function compareLines(found, expected) {
  if (found === expected) {
    return;
  }
  const foundLines = found.split("\n");
  const expectedLines = expected.split("\n");
  let index = 0;
  while (foundLines[index] === expectedLines[index]) {
    index++;
  }
  const line = (lines) => lines[index] ?? "missing";
  throw new Error(`line ${index + 1} is ${line(foundLines)}, expected ${line(expectedLines)}`);
}

// Makes the manifest again with the notes and the date of this one, and compares
// the texts. So a key that is there twice is found too. Takes the options of the command
// and returns the problems.
export function checkManifest(options) {
  const { problems, manifestText } = readRelease(options, SIGNED);
  if (problems.length > 0) {
    return problems;
  }
  attempt(problems, options.check, () => {
    const text = decodeUtf8(readFileSync(options.check));
    const manifest = JSON.parse(text);
    if (!isObject(manifest)) {
      throw new Error("not an object");
    }
    const { notes, pub_date: date } = manifest;
    // A text that isn't well formed can't come from a file with notes.
    if (typeof notes !== "string" || !notes.isWellFormed()) {
      throw new Error("the notes are not a text");
    }
    if (!isDate(date)) {
      throw new Error("pub_date is not a date as this script writes it");
    }
    compareLines(text, manifestText(notes, date));
  });
  return problems;
}

// Compares `SHA256SUMS` in this folder with the files, also with the `.dmg`, which has no
// update signature. Returns the problems.
export function checkSums({ version, dir }) {
  const problems = [];
  attempt(problems, "SHA256SUMS", () => {
    const text = decodeUtf8(readFileSync(join(dir, "SHA256SUMS")));
    compareLines(text, sumsText(dir, releaseFiles(version)));
  });
  return problems;
}

function main(args) {
  const names = ["check", "version", "notes", "base-url", "dir"];
  const options = readOptions(args, names)?.options ?? {};
  const isCheck = options.check !== undefined;
  const unused = isCheck ? "notes" : "check";
  if (names.some((name) => (options[name] === undefined) !== (name === unused))) {
    const rest = "--version <v> --base-url <url> --dir <dir>";
    console.error(`usage: node release/manifest.mjs --notes <file> ${rest}`);
    console.error(`       node release/manifest.mjs --check <latest.json> ${rest}`);
    return 1;
  }
  const problems = isCheck ? checkManifest(options) : make(options);
  if (problems.length === 0) {
    console.log(isCheck ? "latest.json ok" : "latest.json and SHA256SUMS written");
  }
  return report(problems);
}

if (isMain(import.meta.url)) {
  process.exitCode = main(process.argv.slice(2));
}
