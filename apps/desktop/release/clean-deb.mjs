// Takes what doesn't belong there out of a `.deb` from Tauri's bundler, and checks what
// is left.
//
//   node release/clean-deb.mjs <file.deb>
//
// The bundler downloads a library for GStreamer and puts it into each `.deb`, and no
// setting stops it. It is for audio and video, which the app doesn't have. Its licence
// isn't in our texts, and the spec says that the package has no library.
//
// The file is replaced. Exit code 0, or 1 with one line per problem, and then it is as
// it was.

import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  lstatSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { basename, dirname, join, resolve } from "node:path";
import { isDeepStrictEqual } from "node:util";

import { attempt, isMain, readOptions, report } from "./lib/cli.mjs";

const LIBRARY = "usr/lib/signxline/gstreamer-1.0/libgsttauriasset.so";

const PROGRAM = "usr/bin/signxline-desktop";

// Everything else that is in a package, and nothing more. So no file gets into it that
// nobody looked at, and no script that would run as root.
const FILES = [
  "DEBIAN/control",
  "DEBIAN/md5sums",
  PROGRAM,
  "usr/lib/signxline/RUST-STANDARD-LIBRARY.html",
  "usr/lib/signxline/THIRD-PARTY.txt",
  "usr/share/applications/signxline.desktop",
  "usr/share/icons/hicolor/128x128/apps/signxline-desktop.png",
  "usr/share/icons/hicolor/256x256@2/apps/signxline-desktop.png",
  "usr/share/icons/hicolor/32x32/apps/signxline-desktop.png",
];

// What a package needs. The first one is from our configuration, and Tauri adds the rest.
const DEPENDS = "Depends: libdbus-1-3, libwebkit2gtk-4.1-0, libgtk-3-0";
// The only other lines of the control file. Not `Pre-Depends`, `Conflicts` and others,
// which change what happens to the user's system.
const FIELDS = [
  "Architecture",
  "Description",
  "Homepage",
  "Installed-Size",
  "Maintainer",
  "Package",
  "Priority",
  "Section",
  "Version",
];

// The most for one call, in milliseconds. This only ends one that hangs.
const TIMEOUT = 5 * 60_000;

function dpkgDeb(...args) {
  const { error, status, stderr } = spawnSync("dpkg-deb", args, {
    encoding: "utf8",
    timeout: TIMEOUT,
  });
  if (error !== undefined) {
    throw error;
  }
  if (status !== 0) {
    throw new Error(`dpkg-deb ${args[0]}: ${stderr.trim()}`);
  }
}

// The paths of everything in a folder. Those of folders end with "/".
function listPaths(dir, prefix = "") {
  return readdirSync(join(dir, prefix), { withFileTypes: true }).flatMap((entry) => {
    const path = `${prefix}${entry.name}`;
    return entry.isDirectory() ? [`${path}/`, ...listPaths(dir, `${path}/`)] : [path];
  });
}

// The folders that a file is in.
function parents(path) {
  const parts = path.split("/").slice(0, -1);
  return parts.map((_, index) => `${parts.slice(0, index + 1).join("/")}/`);
}

// One text for each path that is missing or too many, or isn't what it should be.
function checkPaths(dir, files) {
  const found = listPaths(dir);
  const expected = [...new Set(files.flatMap((path) => [...parents(path), path]))];
  const wrong = found
    .filter((path) => expected.includes(path))
    .flatMap((path) => {
      // Of a link itself, not of where it leads.
      const stat = lstatSync(join(dir, path));
      if (!stat.isDirectory() && !stat.isFile()) {
        return [`${path} is not a regular file`];
      }
      const mode = stat.isDirectory() || path === PROGRAM ? 0o755 : 0o644;
      const is = stat.mode & 0o7777;
      return is === mode ? [] : [`${path} has the mode ${is.toString(8)}, not ${mode.toString(8)}`];
    });
  return [
    ...expected.filter((path) => !found.includes(path)).map((path) => `${path} is missing`),
    ...found.filter((path) => !expected.includes(path)).map((path) => `${path} must not be there`),
    ...wrong,
  ];
}

function checkControl(dir) {
  const lines = readFileSync(join(dir, "DEBIAN/control"), "utf8").trimEnd().split("\n");
  // A line that starts with white space goes on with the field before it.
  const isMore = (line) => /^\s/.test(line);
  const fields = lines.filter((line) => !isMore(line)).map((line) => line.split(":")[0]);
  const known = [...FIELDS, "Depends"];
  const description = lines.findIndex((line) => line.startsWith("Description:"));
  return [
    ...(lines.every((line, index) => isMore(line) === (description !== -1 && index > description))
      ? []
      : ["DEBIAN/control has a field of more than one line, or one after Description"]),
    ...(lines.filter((line) => line === DEPENDS).length === 1
      ? []
      : [`DEBIAN/control doesn't have the line "${DEPENDS}"`]),
    ...known
      .filter((name) => fields.filter((field) => field === name).length !== 1)
      .map((name) => `DEBIAN/control doesn't have ${name} exactly once`),
    ...fields
      .filter((name) => !known.includes(name))
      .map((name) => `DEBIAN/control must not have ${name}`),
  ];
}

// `dpkg` compares them only if someone asks.
function checkSums(dir, files) {
  const expected = files
    .filter((path) => !path.startsWith("DEBIAN/"))
    .map((path) => {
      const sum = createHash("md5").update(readFileSync(join(dir, path))).digest("hex");
      return `${sum}  ${path}`;
    });
  const lines = readFileSync(join(dir, "DEBIAN/md5sums"), "utf8").trimEnd().split("\n");
  return isDeepStrictEqual(lines.sort(), expected.sort())
    ? []
    : ["DEBIAN/md5sums doesn't fit the files"];
}

// `dpkg` shows the size before it installs, so it must fit the files again.
function removeLibrary(dir) {
  const path = join(dir, LIBRARY);
  const kilobytes = Math.floor(readFileSync(path).length / 1024);
  rmSync(dirname(path), { recursive: true });

  const sums = join(dir, "DEBIAN/md5sums");
  const lines = readFileSync(sums, "utf8").split("\n");
  writeFileSync(sums, lines.filter((line) => !line.endsWith(`  ${LIBRARY}`)).join("\n"));

  const control = join(dir, "DEBIAN/control");
  const text = readFileSync(control, "utf8");
  const size = /^Installed-Size: (\d+)$/m.exec(text);
  if (size === null || Number(size[1]) <= kilobytes) {
    throw new Error("DEBIAN/control has no Installed-Size that fits");
  }
  writeFileSync(control, text.replace(size[0], `Installed-Size: ${size[1] - kilobytes}`));
}

// Returns the problems. The file is only replaced if there are none.
export function cleanDeb(file) {
  const problems = [];
  // `dpkg-deb` makes the files with the rights that the umask leaves.
  process.umask(0o022);
  const path = resolve(file);
  // Beside the file, so that the new one can be renamed.
  const work = attempt(problems, path, () => mkdtempSync(join(dirname(path), "clean-deb-")));
  if (work === undefined) {
    return problems;
  }
  try {
    attempt(problems, basename(path), () => {
      const dir = join(work, "content");
      dpkgDeb("--raw-extract", path, dir);
      // If the library isn't there any more, this script isn't needed any more.
      const files = [...FILES, LIBRARY];
      problems.push(...checkPaths(dir, files));
      if (problems.length === 0) {
        problems.push(...checkControl(dir), ...checkSums(dir, files));
      }
      if (problems.length > 0) {
        return;
      }
      removeLibrary(dir);
      const cleaned = join(work, "cleaned.deb");
      // The same compression as Tauri's. Without the option for the owner, the files
      // would belong to whoever builds the package.
      dpkgDeb("--root-owner-group", "-Zgzip", "--build", dir, cleaned);
      renameSync(cleaned, path);
    });
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
  return problems;
}

function main(args) {
  const files = readOptions(args, [], true)?.files ?? [];
  if (files.length !== 1 || files[0] === "") {
    console.error("usage: node release/clean-deb.mjs <file.deb>");
    return 1;
  }
  const problems = cleanDeb(files[0]);
  if (problems.length === 0) {
    console.log(`package ok: ${basename(files[0])}, without the library for GStreamer`);
  }
  return report(problems);
}

if (isMain(import.meta.url)) {
  process.exitCode = main(process.argv.slice(2));
}
