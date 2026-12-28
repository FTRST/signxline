// Collects the licence texts of everything that is in the app.
//
//   node release/notices.mjs
//
// Writes two files into `src-tauri/gen`, and `tauri.package.conf.json` puts them into
// the packages: THIRD-PARTY.txt for the Rust and npm packages, and
// RUST-STANDARD-LIBRARY.html for Rust's standard library.
//
// Needs cargo-about, the downloaded crates and the list of the page's modules.
// `make desktop-package` takes care of the last two. Exit code 0, or 1 with one line per
// problem. Then there is neither file, also no old one, so that no package is built with
// it.

import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, isAbsolute, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { attempt, isMain, oneLine, report } from "./lib/cli.mjs";
import { decodeUtf8, isObject } from "./lib/data.mjs";
import { isAllowed } from "./npm-licences.mjs";

const APP = fileURLToPath(new URL("../", import.meta.url));
const REPOSITORY = fileURLToPath(new URL("../../../", import.meta.url));
const COPIED = fileURLToPath(new URL("licence-texts/", import.meta.url));
const ENGINE_TEXTS = fileURLToPath(new URL("engine-texts/", import.meta.url));
const SRC_TAURI = join(APP, "src-tauri");
const GEN = join(SRC_TAURI, "gen");

const MODULES = "page-modules.json";
const NOTICES = join(GEN, "THIRD-PARTY.txt");
const LIBRARY = join(GEN, "RUST-STANDARD-LIBRARY.html");

// Another version could find other texts.
const ABOUT_VERSION = "0.9.3";
const INSTALL = `cargo install --locked cargo-about --version ${ABOUT_VERSION} --features cli`;

const OWN_CRATE = "signxline-desktop";
const CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index";

// The crates of this repository that the app uses by path. They are signxline itself, so
// their texts are the repository's LICENSE and NOTICE. No other crate may come from
// anywhere but crates.io.
export const OWN_ENGINE = ["signxline-core", "signxline-fonts", "signxline-pdf", "signxline-seal"];
// The files in `engine-texts` that a crate of the engine needs beside those two. The
// fonts of signxline-fonts are under the SIL Open Font License.
export const ENGINE_ADDITIONS = new Map([["signxline-fonts", ["OFL-1.1.txt"]]]);

// The texts in `licence-texts`, for crates that come without one. `source` is where
// the text was copied from. The page of objc2 only names the licence, and the file
// says so. With `isAddition`, the crate has its own text, but contains something of
// somebody else without one.
export const COPIED_TEXTS = [
  {
    crates: ["alloc-stdlib"],
    file: "alloc-stdlib.txt",
    source:
      "https://github.com/dropbox/rust-alloc-no-stdlib/blob/0a81fd6928ea3b33c8cd484aa4575d50ffb98012/LICENSE",
  },
  {
    crates: ["dlopen2", "dlopen2_derive"],
    file: "dlopen2.txt",
    source:
      "https://github.com/OpenByteDev/dlopen2/blob/cc80e4a0a90d499b677fdf7743699b4b3a43a989/LICENSE",
  },
  {
    crates: ["webview2-com", "webview2-com-macros", "webview2-com-sys"],
    file: "webview2-com.txt",
    source:
      "https://github.com/wravery/webview2-rs/blob/edc2caf886175ccaebe86078c9cfe1ae2a187328/LICENSE",
  },
  {
    crates: ["block2", "objc2", "objc2-encode", "objc2-foundation"],
    file: "objc2.txt",
    source:
      "https://github.com/madsmtm/objc2/blob/d7d2fa23ceaa5e6096c923b081040e5d81b3b9df/LICENSE.md",
  },
  {
    // Microsoft's `WebView2LoaderStatic.lib`, which is linked into the app on Windows.
    // The version is that of `CORE_WEBVIEW_TARGET_PRODUCT_VERSION` in the crate.
    crates: ["webview2-com-sys"],
    file: "webview2-loader.txt",
    source: "https://www.nuget.org/packages/Microsoft.Web.WebView2/1.0.3800.47/License",
    isAddition: true,
  },
];

// Folders of crates that aren't built for the app. libdbus-sys has a copy of D-Bus for
// its feature `vendored`. The app doesn't use that, and a test looks at the lock file.
export const NOT_BUILT = new Map([["libdbus-sys", ["vendor"]]]);
// Texts about code of others that isn't in the app. Each was read, and the hash of its
// text makes sure that a changed one is read again.
export const LEFT_OUT = [
  {
    // By its README, for a file in `examples` and some in `tests`.
    crate: "crossbeam-channel",
    file: "LICENSE-THIRD-PARTY",
    sha256: "d10fa7c720bcb4daad01d60873373dc82a099cb71dde5d143e8d7f6b99325e2e",
  },
  {
    // For comments that were adapted from Apple's documentation.
    crate: "security-framework",
    file: "THIRD_PARTY",
    sha256: "3eadd590fd36d95b96525afc34b2622d5a64fd519106db7e541744c608527260",
  },
];

// These are never in a library.
const NEVER_BUILT = ["benches", "examples", "tests"];

// Not `.spdx`, which names a licence without its text. Not source code, like the
// `copying.rs` of objc2-foundation. The texts for code of others aren't the crate's own.
const LICENCE_FILE = /^(licen[cs]e|copying)(?!.*(third[-_ ]?party|\.(spdx|rs)$))/i;
const NOTICE_FILE = /^(notice|copyright)(?!.*\.(spdx|rs)$)|third[-_ ]?party(?!.*\.rs$)/i;
const SOURCE_FILE = /\.(asm|c|cc|cpp|h|hpp|inc|inl|js|m|mm|rs|s|swift|ts)$/i;

// A sentence of each licence whose standard text is a template. Others have it too, but
// a text without it isn't this licence.
const PHRASES = new Map([
  ["MIT", "Permission is hereby granted, free of charge"],
  ["BSD-3-Clause", "Redistribution and use in source and binary forms"],
  ["ISC", "Permission to use, copy, modify, and/or distribute this software for any"],
]);

// What a template has where a name or a year belongs. The text of Apache-2.0 has
// `[yyyy]` in its appendix, which is no gap.
const PLACEHOLDER = /<(year|copyright holders?|owner)>|\[(year|fullname)\]/i;

// More than any text or source file has. A wrong path can't make this read all of a
// huge file.
const MOST_BYTES = 20_000_000;

// The characters in a line, for our own text and the headings.
const WIDTH = 70;
const RULE = "=".repeat(WIDTH);

function cleanText(text) {
  return text.replace(/\r\n?/g, "\n").trim();
}

// The text of a file. The message of an error has the name.
export function readText(folder, name) {
  try {
    const path = join(folder, name);
    const stat = statSync(path);
    if (!stat.isFile()) {
      throw new Error("not a regular file");
    }
    if (stat.size > MOST_BYTES) {
      throw new Error(`${stat.size} bytes are too many for a text`);
    }
    return cleanText(decodeUtf8(readFileSync(path)));
  } catch (error) {
    throw new Error(`${name}: ${error.message}`);
  }
}

// The texts of the files in this folder itself whose names fit.
function readTexts(folder, pattern) {
  return readdirSync(folder, { withFileTypes: true })
    .filter((entry) => entry.isFile() && pattern.test(entry.name))
    .map((entry) => readText(folder, entry.name));
}

// The paths of the files in a folder and its subfolders. Links aren't followed.
function listFiles(folder, isLeftOut, prefix = "") {
  return readdirSync(join(folder, prefix), { withFileTypes: true }).flatMap((entry) => {
    const path = `${prefix}${entry.name}`;
    if (entry.isDirectory()) {
      return isLeftOut(path) ? [] : listFiles(folder, isLeftOut, `${path}/`);
    }
    return entry.isFile() ? [path] : [];
  });
}

// Neighbouring lines are one comment, also with empty ones or a line of slashes between
// them. Lines of documentation are one of their own, or all of it would come with the
// notice above it.
const COMMENT =
  /\/\*[\s\S]*?\*\/|(?:^[ \t]*\/\/(?:(?![/!])|\/+[ \t]*$).*\n?(?:[ \t]*\n)*)+|(?:^[ \t]*\/\/[/!].*\n?)+/gm;
// Not each "(c)", which can be the third item of a list: with a year, or with a name at
// the start of a line.
const COPYRIGHT = /\bcopyright\b|(\(c\)|©) ?\d{4}|@license/i;
const COPYRIGHT_NAME = /^[ \t/*!]*(\([cC]\)|©) \p{Lu}\p{Ll}/mu;

// Comments with a copyright line. Packages contain code of others, whose notice is
// often only there.
function noticesInCode(code) {
  const comments = cleanText(code).match(COMMENT) ?? [];
  return comments
    .filter((comment) => COPYRIGHT.test(comment) || COPYRIGHT_NAME.test(comment))
    .map((comment) => cleanText(comment.replace(/^[ \t]+/gm, (space) => space.slice(0, 1))));
}

function sha256(text) {
  return createHash("sha256").update(text).digest("hex");
}

// What a crate has beside the licence files in its folder itself: those in subfolders,
// all its notices, and the comments in its code. A comment can show a template, so it
// isn't checked like a text.
function readInnerTexts({ name, folder }) {
  const leftOut = [...NEVER_BUILT, ...(NOT_BUILT.get(name) ?? [])];
  const files = [];
  const comments = [];
  for (const path of listFiles(folder, (inner) => leftOut.includes(inner))) {
    const file = basename(path);
    if (NOTICE_FILE.test(file) || (path !== file && LICENCE_FILE.test(file))) {
      files.push(readText(folder, path));
    } else if (SOURCE_FILE.test(file)) {
      comments.push(...noticesInCode(readText(folder, path)));
    }
  }
  return { files, comments };
}

// Throws if the text can't be the whole one.
export function checkText(text) {
  if (text === "") {
    throw new Error("a licence text is empty");
  }
  const placeholder = PLACEHOLDER.exec(text)?.[0];
  if (placeholder !== undefined) {
    throw new Error(`a licence text has the placeholder ${placeholder}`);
  }
}

function nameOf({ name, version }) {
  return `${name} ${version}`;
}

// Whether the folder has the file, also in a subfolder, but isn't the file itself.
function isInside(folder, file) {
  const path = relative(resolve(folder), resolve(file));
  return path !== "" && !path.startsWith("..") && !isAbsolute(path);
}

// Whether the crate is one of the engine: a listed name, by path, with its manifest in
// the repository but not in the app's own folder, and under signxline's licence. Only
// when `engine` says where the repository is.
function isEngine(crate, engine) {
  if (engine === undefined || !OWN_ENGINE.includes(crate.name) || crate.source !== null) {
    return false;
  }
  if (crate.license !== "Apache-2.0" || typeof crate.manifest_path !== "string") {
    return false;
  }
  const manifest = crate.manifest_path;
  return (
    isAbsolute(manifest) &&
    isInside(engine.repository, manifest) &&
    !isInside(join(engine.repository, "apps", "desktop"), manifest)
  );
}

// The crates in the JSON of cargo-about, each with its folder and the texts that were
// found. `missing` has the licences for which cargo-about found no file and filled in
// the standard text. For Apache-2.0 that is the licence itself. Any other one is a
// template without the copyright line.
function readCrates(problems, about, engine) {
  const crates = new Map();
  for (const { package: crate, license: licence } of about.crates) {
    if (crate.name !== OWN_CRATE) {
      // The notices say that the source is there. That of the engine is in this
      // repository.
      const isOwn = isEngine(crate, engine);
      if (crate.source !== CRATES_IO && !isOwn) {
        problems.push(`${nameOf(crate)}: it isn't from crates.io`);
      }
      const folder = dirname(crate.manifest_path);
      const { name, version } = crate;
      crates.set(nameOf(crate), {
        name,
        version,
        licence,
        folder,
        texts: new Set(),
        missing: new Set(),
        isEngine: isOwn,
      });
    }
  }
  for (const { id, text, source_path: source, used_by: users } of about.licenses) {
    for (const { crate } of users.filter((user) => user.crate.name !== OWN_CRATE)) {
      const entry = crates.get(nameOf(crate));
      if (entry === undefined) {
        problems.push(`${nameOf(crate)}: it has a licence text, but isn't in the list of crates`);
      } else if (typeof source === "string" || id === "Apache-2.0") {
        // From a source file, cargo-about takes all of the code.
        const notices = SOURCE_FILE.test(source ?? "") ? noticesInCode(text) : [];
        for (const found of notices.length > 0 ? notices : [cleanText(text)]) {
          entry.texts.add(found);
        }
      } else {
        entry.missing.add(id);
      }
    }
  }
  return [...crates.values()];
}

// Whether the texts have this licence, or another one that the crate leaves as a
// choice.
function hasLicence(texts, id, expression) {
  const isChoice = /^[\w.-]+( OR [\w.-]+)+$/.test(expression);
  return (isChoice ? expression.split(" OR ") : [id]).some((name) => {
    const phrase = PHRASES.get(name);
    return phrase !== undefined && texts.some((text) => text.replace(/\s+/g, " ").includes(phrase));
  });
}

// The names of the files in a folder. One that isn't there has none.
function readFolder(folder) {
  try {
    return readdirSync(folder);
  } catch (error) {
    if (error.code === "ENOENT") {
      return [];
    }
    throw error;
  }
}

// Takes the JSON of cargo-about, a table like `COPIED_TEXTS` and the folder with its
// files, and a list like `LEFT_OUT`. Returns the crates with their texts, without our own
// one. With `engine`, the folder of the repository and that of the files of
// `ENGINE_ADDITIONS`, the crates of `OWN_ENGINE` may come from there.
export function rustPackages(problems, about, { table, folder, leftOut = [], engine }) {
  if (!isObject(about) || !Array.isArray(about.crates) || !Array.isArray(about.licenses)) {
    problems.push("cargo about: its output is not a list of crates and licences");
    return [];
  }
  const crates = readCrates(problems, about, engine);
  if (crates.length === 0) {
    problems.push("cargo about: there is no crate in its output");
    return [];
  }

  const used = new Set();
  const copiedTexts = (name, isAddition) =>
    table
      .filter((row) => row.crates.includes(name) && Boolean(row.isAddition) === isAddition)
      .map((row) => {
        used.add(`${row.file} ${name}`);
        return readText(folder, row.file);
      });
  const missingTexts = (crate) => {
    const own = readTexts(crate.folder, LICENCE_FILE);
    return own.length > 0 ? own : copiedTexts(crate.name, false);
  };
  // Those of signxline itself, beside what was found for the crate.
  const engineTexts = (crate) =>
    crate.isEngine
      ? [
          readText(engine.repository, "LICENSE"),
          readText(engine.repository, "NOTICE"),
          ...(ENGINE_ADDITIONS.get(crate.name) ?? []).map((file) => readText(engine.folder, file)),
        ]
      : [];

  const packages = [];
  for (const crate of crates) {
    attempt(problems, nameOf(crate), () => {
      const found = crate.missing.size > 0 ? missingTexts(crate) : [];
      if (crate.texts.size + found.length === 0) {
        throw new Error("there is no licence text");
      }
      for (const id of crate.missing) {
        if (!hasLicence(found, id, crate.licence)) {
          throw new Error(`there is no text of ${id}`);
        }
      }
      const added = [...copiedTexts(crate.name, true), ...engineTexts(crate)];
      const { files, comments } = readInnerTexts(crate);
      const isLeftOut = (text) => {
        const rows = leftOut.filter((row) => row.crate === crate.name);
        const row = rows.find((row) => row.sha256 === sha256(text));
        used.add(row);
        return row !== undefined;
      };
      const inner = files.filter((text) => !isLeftOut(text));
      const whole = [...crate.texts, ...found, ...added, ...inner];
      for (const text of whole) {
        checkText(text);
      }
      const texts = [...new Set([...whole, ...comments])];
      packages.push({ name: crate.name, version: crate.version, licence: crate.licence, texts });
    });
  }

  // Nothing may stay here that no crate needs any more.
  for (const { crates: names, file } of table) {
    for (const name of names.filter((name) => !used.has(`${file} ${name}`))) {
      problems.push(`licence-texts/${file}: the table names it for ${name}, which doesn't need it`);
    }
  }
  for (const row of leftOut.filter((row) => !used.has(row))) {
    problems.push(`${row.crate}: ${row.file} isn't the text that was left out; read it again`);
  }
  const files = table.map(({ file }) => file);
  for (const name of readdirSync(folder).sort()) {
    if (!files.includes(name)) {
      problems.push(`licence-texts/${name}: the table doesn't name it`);
    }
  }
  if (engine !== undefined) {
    const named = [...ENGINE_ADDITIONS.values()].flat();
    for (const name of readFolder(engine.folder).sort()) {
      if (!named.includes(name)) {
        problems.push(`engine-texts/${name}: the table doesn't name it`);
      }
    }
  }
  return packages;
}

// What `vite.config.ts` wrote when the page was built.
export function readPageModules(folder) {
  try {
    return JSON.parse(decodeUtf8(readFileSync(join(folder, MODULES))));
  } catch (error) {
    if (error.code === "ENOENT") {
      throw new Error("it is missing; run `make desktop-package`, which builds the page first");
    }
    throw error;
  }
}

// The folder of the package that a module belongs to, "" for our own modules, or null
// if nobody knows whose it is.
function packageFolder(id) {
  const parts = id.split("/");
  // An absolute path has an empty part at its start.
  if (/[\0\\]/.test(id) || parts.some((part) => ["", ".", ".."].includes(part))) {
    return null;
  }
  const last = parts.lastIndexOf("node_modules");
  if (last === -1) {
    return id === "index.html" || (parts[0] === "src" && parts.length > 1) ? "" : null;
  }
  // A package with a scope has two parts. After them comes the file.
  const end = last + (parts[last + 1]?.startsWith("@") ? 3 : 2);
  return parts[0] === "node_modules" && parts.length > end ? parts.slice(0, end).join("/") : null;
}

function npmPackage(root, folder, ids) {
  const path = join(root, folder);
  const { name, version, license: licence } = JSON.parse(readText(path, "package.json"));
  if (![name, version, licence].every((value) => typeof value === "string" && value !== "")) {
    throw new Error("package.json has no name, no version or no licence");
  }
  // Only a listed licence, as npm-licences.mjs checks it in the lock file.
  let allowed;
  try {
    allowed = isAllowed(licence);
  } catch {
    throw new Error(`not a licence expression: ${JSON.stringify(licence)}`);
  }
  if (!allowed) {
    throw new Error(`licence not in the list: ${licence}`);
  }
  const licences = readTexts(path, LICENCE_FILE);
  if (licences.length === 0) {
    throw new Error("there is no licence file");
  }
  const whole = [...licences, ...readTexts(path, NOTICE_FILE)];
  for (const text of whole) {
    checkText(text);
  }
  const comments = ids.flatMap((id) => noticesInCode(readText(root, id)));
  const texts = [...new Set([...whole, ...comments])];
  return { name, version, licence, texts, isNpm: true };
}

// Takes the list of modules, and the folder that their names are relative to. Returns
// the npm packages in the page with their texts.
export function npmPackages(problems, modules, root) {
  if (!Array.isArray(modules) || !modules.every((id) => typeof id === "string")) {
    problems.push(`${MODULES}: not a list of names`);
    return [];
  }
  if (modules.length === 0) {
    problems.push(`${MODULES}: the list is empty`);
    return [];
  }
  const folders = new Map();
  let areAllKnown = true;
  for (const id of modules) {
    const folder = packageFolder(id);
    if (folder === null) {
      areAllKnown = false;
      problems.push(`${MODULES}: nobody knows the licence of ${JSON.stringify(id)}`);
    } else if (folder !== "") {
      folders.set(folder, [...(folders.get(folder) ?? []), id]);
    }
  }
  // The page always has Vue in it, so the list would be wrong.
  if (folders.size === 0 && areAllKnown) {
    problems.push(`${MODULES}: there is no package in the list`);
  }
  const packages = [];
  for (const [folder, ids] of folders) {
    attempt(problems, folder, () => packages.push(npmPackage(root, folder, ids)));
  }
  return packages;
}

// The bytes of the notices that come with the toolchain in this folder.
export function readStandardLibrary(sysroot) {
  const name = "COPYRIGHT-library.html";
  const bytes = readFileSync(join(sysroot, "share", "doc", "rust", name));
  if (bytes.toString("latin1").trim() === "") {
    throw new Error(`${name} is empty`);
  }
  return bytes;
}

// The number alone. The rest of what `rustc --version` prints has a date in it.
export function readRustVersion(text) {
  const version = /^rustc (\d+\.\d+\.\d+\S*)/.exec(text)?.[1];
  if (version === undefined) {
    throw new Error(`not a version of rustc: ${text.trim()}`);
  }
  return version;
}

// Puts the items into lines, with commas between them.
function wrap(items) {
  const lines = [];
  for (const [index, item] of items.entries()) {
    const part = index === items.length - 1 ? item : `${item},`;
    const longer = `${lines.at(-1)} ${part}`;
    if (lines.length > 0 && longer.length <= WIDTH) {
      lines[lines.length - 1] = longer;
    } else {
      lines.push(part);
    }
  }
  return lines.join("\n");
}

// By the numbers of the characters, which is the same on every computer.
function compare(a, b) {
  return Number(a > b) - Number(a < b);
}

function introduce(rustVersion) {
  return `Licences of the signxline desktop app

signxline is licensed under the Apache License, Version 2.0. That is
the first text below.

The app contains the packages that are named below, each above its
licence texts and notices. A text that several packages share is there
once.

The source code of each package is public, at this address with the
name and the version from below:
- packages marked with npm:
  https://www.npmjs.com/package/<name>/v/<version>
- ${OWN_ENGINE.slice(0, -1).join(", ")} and ${OWN_ENGINE.at(-1)}:
  part of signxline, https://github.com/occupysaas/signxline
- all others: https://crates.io/crates/<name>/<version>

The app also contains the standard library of Rust ${rustVersion}.
Its notices are in the file RUST-STANDARD-LIBRARY.html, which comes
with the app.
`;
}

// The content of THIRD-PARTY.txt. Takes signxline's own licence text, the version of
// Rust, and the packages. The same packages in another order give the same text. The
// server's list begins with another introduction (scripts/notices.mjs).
export function makeNotices({ licence, rustVersion, packages, introduction = introduce(rustVersion) }) {
  // The packages of each text.
  const users = new Map([[licence, new Set()]]);
  for (const entry of packages) {
    const label = oneLine(`${nameOf(entry)} (${entry.licence}${entry.isNpm ? ", npm" : ""})`);
    for (const text of entry.texts) {
      users.set(text, (users.get(text) ?? new Set()).add(label));
    }
  }
  const own = ["signxline (Apache-2.0)", ...[...users.get(licence)].sort()];
  users.delete(licence);
  const others = [...users]
    .map(([text, labels]) => ({ heading: wrap([...labels].sort()), text }))
    .sort((a, b) => compare(a.heading, b.heading) || compare(a.text, b.text));

  const sections = [{ heading: wrap(own), text: licence }, ...others].map(
    ({ heading, text }) => `\n${RULE}\n${heading}\n${RULE}\n\n${text}\n`,
  );
  return introduction + sections.join("");
}

// What the program prints. It runs in a folder of the repository, so that the toolchain
// in `rust-toolchain.toml` counts.
export function run(command, args, folder = SRC_TAURI) {
  const { error, status, signal, stdout, stderr } = spawnSync(command, args, {
    cwd: folder,
    encoding: "utf8",
    windowsHide: true,
  });
  if (error !== undefined) {
    throw error;
  }
  if (status !== 0) {
    const how = signal === null ? `exit code ${status}` : `signal ${signal}`;
    throw new Error(`${how}: ${stderr.trim()}`);
  }
  return stdout;
}

// The JSON of cargo-about for the crate in this folder, which has an `about.toml`.
export function runCargoAbout(folderOfCrate = SRC_TAURI) {
  const cargo = process.env.CARGO || "cargo";
  let version;
  try {
    version = run(cargo, ["about", "--version"]).trim();
  } catch (error) {
    throw new Error(`it can't be started; install it with \`${INSTALL}\` (${error.message})`);
  }
  if (version !== `cargo-about ${ABOUT_VERSION}`) {
    throw new Error(`this is ${version}, not ${ABOUT_VERSION}; install it with \`${INSTALL}\``);
  }
  const folder = mkdtempSync(join(tmpdir(), "notices-"));
  try {
    const file = join(folder, "about.json");
    const how = ["-c", "about.toml", "--locked", "--offline", "--fail", "--format", "json"];
    run(cargo, ["about", "generate", ...how, "-o", file], folderOfCrate);
    return JSON.parse(decodeUtf8(readFileSync(file)));
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
}

// Everything that goes into the two files. Some of it is missing if there is a
// problem.
function collect(problems) {
  const rustc = process.env.RUSTC || "rustc";
  const table = {
    table: COPIED_TEXTS,
    folder: COPIED,
    leftOut: LEFT_OUT,
    engine: { repository: REPOSITORY, folder: ENGINE_TEXTS },
  };
  const crates = attempt(problems, "cargo about", () =>
    rustPackages(problems, runCargoAbout(), table),
  );
  const npm = attempt(problems, MODULES, () => npmPackages(problems, readPageModules(GEN), APP));
  const rustVersion = attempt(problems, "rustc", () => readRustVersion(run(rustc, ["--version"])));
  const library = attempt(problems, "Rust's standard library", () =>
    readStandardLibrary(run(rustc, ["--print", "sysroot"]).replace(/\r?\n$/, "")),
  );
  const licence = attempt(problems, "signxline", () => {
    const text = readText(REPOSITORY, "LICENSE");
    checkText(text);
    return text;
  });
  return { crates, npm, rustVersion, library, licence };
}

function removeFiles(problems) {
  for (const path of [NOTICES, LIBRARY]) {
    attempt(problems, path, () => rmSync(path, { force: true }));
  }
}

function main(args) {
  const problems = [];
  // At the start too, because this script could be stopped in between.
  removeFiles(problems);
  if (args.length !== 0) {
    console.error("usage: node release/notices.mjs");
    return 1;
  }
  const { crates, npm, rustVersion, library, licence } = collect(problems);
  if (problems.length === 0) {
    attempt(problems, GEN, () => {
      const packages = [...crates, ...npm];
      mkdirSync(GEN, { recursive: true });
      writeFileSync(NOTICES, makeNotices({ licence, rustVersion, packages }));
      writeFileSync(LIBRARY, library);
      const texts = new Set([licence, ...packages.flatMap((entry) => entry.texts)]);
      const counts = `${crates.length} crates, ${npm.length} npm packages, ${texts.size} texts`;
      console.log(`licence texts written: ${counts}`);
    });
  }
  if (problems.length > 0) {
    removeFiles(problems);
  }
  return report(problems);
}

if (isMain(import.meta.url)) {
  process.exitCode = main(process.argv.slice(2));
}
