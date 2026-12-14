// Checks the macOS update file before it is signed.
//
//   node release/check-archive.mjs <file> [<signxline.app>]
//
// The updater drops the first part of every path, whatever it is, so an archive
// with anything beside `signxline.app` would be installed wrongly. With the app,
// the archive must also have all of its files and nothing else. Exit code 0, or 1
// with the first problem.
//
// This reads the archive itself. `tar -t` isn't used, because macOS's tar may
// not list the `._` files, which are one of the things to find.

import { lstatSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { crc32, inflateRawSync } from "node:zlib";

import { attempt, isMain, report } from "./lib/cli.mjs";
import { decodeUtf8 } from "./lib/data.mjs";

const BLOCK = 512;
const APP = "signxline.app";
const PROGRAM = `${APP}/Contents/MacOS/signxline-desktop`;
const NEEDED = [`${APP}/Contents/Info.plist`, PROGRAM];

const FILE = "0";
const FOLDER = "5";

// Type and flags of a gzip file that has nothing optional in its header.
const GZIP = Buffer.from([0x1f, 0x8b, 0x08, 0x00]);
const GZIP_HEADER = 10;
const GZIP_END = 8;

// Node's `gunzipSync` reads all parts of a gzip file that has more than one, and
// the updater only the first, which could be an empty one. So this reads one
// part, and nothing may come after it.
function unpack(bytes) {
  if (bytes.length < GZIP_HEADER + GZIP_END) {
    throw new Error("too short for a gzip file");
  }
  if (!bytes.subarray(0, GZIP.length).equals(GZIP)) {
    throw new Error("not a gzip file with a plain header");
  }
  let inflated;
  try {
    inflated = inflateRawSync(bytes.subarray(GZIP_HEADER), { info: true });
  } catch (error) {
    throw new Error(`not a whole gzip file: ${error.message}`);
  }
  const tar = inflated.buffer;
  const end = GZIP_HEADER + inflated.engine.bytesWritten;
  if (end + GZIP_END > bytes.length) {
    throw new Error("the end of the gzip file is cut off");
  }
  if (end + GZIP_END < bytes.length) {
    throw new Error("the gzip file has something after its first part");
  }
  if (bytes.readUInt32LE(end) !== crc32(tar)) {
    throw new Error("the checksum of the gzip file is wrong");
  }
  if (bytes.readUInt32LE(end + 4) !== tar.length % 2 ** 32) {
    throw new Error("the length in the gzip file is wrong");
  }
  return tar;
}

function isZero(bytes) {
  return bytes.every((byte) => byte === 0);
}

// The number in a field, or null if it isn't written as this format says.
function readOctal(field) {
  const digits = /^([0-7]+)[\0 ]+$/.exec(field.toString("latin1"))?.[1];
  return digits === undefined ? null : Number.parseInt(digits, 8);
}

function readText(field) {
  const end = field.indexOf(0);
  return decodeUtf8(end === -1 ? field : field.subarray(0, end));
}

// The sum of all bytes, with spaces in the place of the checksum itself.
function checksum(header) {
  const copy = Buffer.from(header);
  copy.fill(" ", 148, 156);
  return copy.reduce((sum, byte) => sum + byte, 0);
}

function readHeader(header) {
  if (readOctal(header.subarray(148, 156)) !== checksum(header)) {
    throw new Error("the checksum is wrong");
  }
  if (header.toString("latin1", 257, 265) !== "ustar\0" + "00") {
    throw new Error("the format is not ustar");
  }
  const size = readOctal(header.subarray(124, 136));
  if (size === null) {
    throw new Error("the size is not an octal number");
  }
  const mode = readOctal(header.subarray(100, 108));
  if (mode === null) {
    throw new Error("the mode is not an octal number");
  }
  const prefix = readText(header.subarray(345, 500));
  const name = readText(header.subarray(0, 100));
  const type = header.toString("latin1", 156, 157);
  return {
    name: prefix === "" ? name : `${prefix}/${name}`,
    type: type === "\0" ? FILE : type,
    size,
    mode,
  };
}

// The rights that an entry needs at least. The updater sets exactly those in the
// archive. A program that can't be started can't update itself again either. In
// a folder that can't be written, the updater can't put the next file. And
// without rights for others, only one user of the Mac could start the app.
function neededMode(path, type) {
  if (type === FOLDER) {
    return 0o755;
  }
  return path === PROGRAM ? 0o555 : 0o444;
}

// The rights that an entry may have at most. Setuid, setgid and the sticky bit
// have no use in the app, and neither has the right of the group or of others
// to write in it.
const ALLOWED = 0o755;

// Throws if an entry breaks a rule. Returns its name without the `/` that a
// folder has at its end.
function checkEntry({ name, type, size, mode }) {
  // This also refuses the headers that give the next entry another name, and
  // links, because the updater would write through them. The app has none.
  if (type !== FILE && type !== FOLDER) {
    throw new Error(`type ${JSON.stringify(type)} is not a file or a folder`);
  }
  if (type === FOLDER && size !== 0) {
    throw new Error("a folder can't have content");
  }
  if (!name.startsWith(`${APP}/`)) {
    throw new Error(`the name doesn't start with ${APP}/`);
  }
  const parts = name.split("/");
  if (type === FOLDER && parts.at(-1) === "") {
    parts.pop();
  }
  for (const part of parts) {
    if (part === "" || part === "." || part === "..") {
      throw new Error(`the name has the part "${part}"`);
    }
    if (part.startsWith("._")) {
      throw new Error('a part of the name starts with "._"');
    }
  }
  const path = parts.join("/");
  const needed = neededMode(path, type);
  if ((mode & needed) !== needed) {
    throw new Error(`the mode is ${mode.toString(8)}, and it needs at least ${needed.toString(8)}`);
  }
  if ((mode & ~ALLOWED) !== 0) {
    throw new Error(`the mode is ${mode.toString(8)}, and it may have no more than ${ALLOWED.toString(8)}`);
  }
  return path;
}

// The files and folders of an app on this computer, with their names in the
// archive. Throws if there is anything else in it.
export function listApp(path) {
  const list = new Map();
  const add = (from, name) => {
    const stat = lstatSync(from);
    if (stat.isDirectory()) {
      list.set(name, { type: FOLDER, size: 0 });
      for (const child of readdirSync(from).sort()) {
        add(join(from, child), `${name}/${child}`);
      }
    } else if (stat.isFile()) {
      list.set(name, { type: FILE, size: stat.size });
    } else {
      throw new Error(`${name}: neither a file nor a folder`);
    }
  };
  add(path, APP);
  return list;
}

// Throws at the first entry that is only on one side or not the same.
function compareWithApp(entries, app) {
  for (const [name, { type, size }] of app) {
    const entry = entries.get(name);
    if (entry === undefined) {
      throw new Error(`${name}: in the app, but not in the archive`);
    }
    if (entry.type !== type) {
      throw new Error(`${name}: a file on one side and a folder on the other`);
    }
    if (entry.size !== size) {
      throw new Error(`${name}: ${entry.size} bytes in the archive, but ${size} in the app`);
    }
  }
  for (const name of entries.keys()) {
    if (!app.has(name)) {
      throw new Error(`${name}: in the archive, but not in the app`);
    }
  }
}

// Takes the bytes of the `.app.tar.gz`, and what `listApp` returns if the two
// are to be compared. Returns the number of entries, or throws at the first
// problem.
export function checkArchive(bytes, app = null) {
  const tar = unpack(bytes);
  const entries = new Map();
  // A Mac usually takes names for the same that differ only in their case.
  const seen = new Set();
  let offset = 0;
  for (;;) {
    const header = tar.subarray(offset, offset + BLOCK);
    if (header.length < BLOCK) {
      throw new Error("the archive is cut off");
    }
    if (isZero(header)) {
      break;
    }
    let entry;
    try {
      entry = readHeader(header);
    } catch (error) {
      throw new Error(`the entry at byte ${offset}: ${error.message}`);
    }
    let path;
    try {
      path = checkEntry(entry);
    } catch (error) {
      throw new Error(`${entry.name}: ${error.message}`);
    }
    const sameName = path.normalize("NFC").toLowerCase();
    if (seen.has(sameName)) {
      throw new Error(`${entry.name}: the name is there twice`);
    }
    seen.add(sameName);
    // `tar` always writes it so. Otherwise the updater would make the folder
    // itself, with other rights.
    const parent = path.slice(0, path.lastIndexOf("/"));
    if (path !== APP && entries.get(parent)?.type !== FOLDER) {
      throw new Error(`${entry.name}: its folder doesn't come before it`);
    }
    entries.set(path, entry);
    offset += BLOCK + Math.ceil(entry.size / BLOCK) * BLOCK;
    if (offset > tar.length) {
      throw new Error(`${entry.name}: the content is cut off`);
    }
  }

  const end = tar.subarray(offset);
  if (end.length < 2 * BLOCK) {
    throw new Error("the archive is cut off");
  }
  if (!isZero(end)) {
    throw new Error("there is something after the end of the archive");
  }

  for (const name of NEEDED) {
    const entry = entries.get(name);
    if (entry?.type !== FILE) {
      throw new Error(`${name}: there is no such file in the archive`);
    }
    if (entry.size === 0) {
      throw new Error(`${name}: the file is empty`);
    }
  }
  if (app !== null) {
    compareWithApp(entries, app);
  }
  return entries.size;
}

function main(args) {
  if (args.length !== 1 && args.length !== 2) {
    console.error("usage: node release/check-archive.mjs <file> [<signxline.app>]");
    return 1;
  }
  const [file, path] = args;
  const problems = [];
  const app = path === undefined ? null : attempt(problems, path, () => listApp(path));
  if (problems.length > 0) {
    return report(problems);
  }
  attempt(problems, file, () => {
    console.log(`archive ok: ${checkArchive(readFileSync(file), app)} entries`);
  });
  return report(problems);
}

if (isMain(import.meta.url)) {
  process.exitCode = main(process.argv.slice(2));
}
