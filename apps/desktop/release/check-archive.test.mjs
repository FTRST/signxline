// Also covers `pack-macos.sh`.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";

import { checkArchive, listApp } from "./check-archive.mjs";

const SCRIPT = fileURLToPath(new URL("check-archive.mjs", import.meta.url));
const PACK = fileURLToPath(new URL("pack-macos.sh", import.meta.url));

const CONTENTS = "signxline.app/Contents";
const EXECUTABLE = `${CONTENTS}/MacOS/signxline-desktop`;

// One entry of a `ustar` archive. The options make ones that `tar` wouldn't.
function entry(
  name,
  { content = "", type = "0", prefix = "", mode = "0000755\0", size, magic = "ustar\0" } = {},
) {
  const header = Buffer.alloc(512);
  Buffer.from(name).copy(header, 0, 0, 100);
  header.write(mode, 100);
  header.write("0000000\0", 108);
  header.write("0000000\0", 116);
  header.write(size ?? `${content.length.toString(8).padStart(11, "0")}\0`, 124, "latin1");
  header.write("00000000000\0", 136);
  header.write(" ".repeat(8), 148);
  header.write(type, 156);
  header.write(magic, 257);
  header.write("00", 263);
  header.write(prefix, 345, 155);
  const sum = header.reduce((total, byte) => total + byte, 0);
  header.write(`${sum.toString(8).padStart(6, "0")}\0`, 148);

  const blocks = Buffer.alloc(Math.ceil(content.length / 512) * 512);
  blocks.write(content);
  return Buffer.concat([header, blocks]);
}

const END = Buffer.alloc(1024);
const INFO = entry(`${CONTENTS}/Info.plist`, { content: "<plist/>", mode: "0000644\0" });
const PROGRAM = entry(EXECUTABLE, { content: "x".repeat(1000) });
const FOLDERS = ["signxline.app/", `${CONTENTS}/`, `${CONTENTS}/MacOS/`].map((name) =>
  entry(name, { type: "5" }),
);
const GOOD = [FOLDERS[0], FOLDERS[1], INFO, FOLDERS[2], PROGRAM];

function pack(entries, end = END) {
  return gzipSync(Buffer.concat([...entries, end]));
}

function assertRefused(bytes, message) {
  assert.throws(() => checkArchive(bytes), { message });
}

// A good archive with one entry more is refused.
function assertEntryRefused(bad, message) {
  assertRefused(pack([...GOOD, bad]), message);
}

function folder(t) {
  const dir = mkdtempSync(join(tmpdir(), "check-archive-"));
  t.after(() => rmSync(dir, { recursive: true }));
  return dir;
}

test("good_archive_is_accepted", () => {
  assert.equal(checkArchive(pack(GOOD)), 5);
  assert.equal(checkArchive(pack([...FOLDERS, PROGRAM, INFO])), 5);
  // `tar` fills the last record with zeros.
  assert.equal(checkArchive(pack(GOOD, Buffer.alloc(10240))), 5);
  const more = [
    entry(`${CONTENTS}/old`, { type: "\0", content: "x" }),
    entry(`${CONTENTS}/empty`),
    entry(`${CONTENTS}/ü..a._b`, { content: "x".repeat(512) }),
    entry(`${CONTENTS}/spaces`, { content: "x", size: "0000000001 " }),
    // How macOS's `tar` writes the mode.
    entry(`${CONTENTS}/mode`, { content: "x", mode: "000755 \0" }),
  ];
  assert.equal(checkArchive(pack([...GOOD, ...more])), 10);
});

test("archive_with_a_dot_folder_is_refused", () => {
  const name = "./signxline.app/Contents/a";
  assertEntryRefused(entry(name), `${name}: the name doesn't start with signxline.app/`);
  const inside = "signxline.app/./a";
  assertEntryRefused(entry(inside), `${inside}: the name has the part "."`);
});

test("archive_with_apple_files_is_refused", () => {
  for (const name of [`${CONTENTS}/._Info.plist`, "signxline.app/._Contents/a"]) {
    assertEntryRefused(entry(name), `${name}: a part of the name starts with "._"`);
  }
});

test("archive_with_a_parent_path_is_refused", () => {
  for (const name of ["signxline.app/../a", `${CONTENTS}/..`]) {
    assertEntryRefused(entry(name), `${name}: the name has the part ".."`);
  }
});

test("archive_with_something_beside_the_app_is_refused", () => {
  for (const name of [
    "other.app/Contents/Info.plist",
    "README",
    "._signxline.app",
    "signxline.app",
    "signxline.app2/x",
    "/signxline.app/x",
    "Signxline.app/x",
    "",
  ]) {
    assertEntryRefused(entry(name), `${name}: the name doesn't start with signxline.app/`);
  }
});

test("empty_parts_of_a_name_are_refused", () => {
  for (const [name, type] of [
    [`${CONTENTS}//a`, "0"],
    [`${CONTENTS}/a//`, "5"],
    // Only a folder may have it at its end.
    [`${CONTENTS}/a/`, "0"],
  ]) {
    assertEntryRefused(entry(name, { type }), `${name}: the name has the part ""`);
  }
});

test("other_types_are_refused", () => {
  const name = `${CONTENTS}/a`;
  // Extension headers, a hard and a symbolic link, devices, a pipe, a reserved
  // one, a sparse file of GNU tar.
  for (const type of ["x", "g", "L", "K", "1", "2", "3", "4", "6", "7", "S"]) {
    const message = `${name}: type "${type}" is not a file or a folder`;
    assertEntryRefused(entry(name, { type }), message);
  }
  const bad = entry(name, { type: "5", content: "x" });
  assertEntryRefused(bad, `${name}: a folder can't have content`);
});

test("rights_must_be_enough", () => {
  const withMode = (name, mode, type = "0") =>
    entry(name, { type, content: type === "0" ? "x" : "", mode: `0000${mode}\0` });
  const info = `${CONTENTS}/Info.plist`;

  // The least that is needed.
  const least = [...FOLDERS, withMode(info, "444"), withMode(EXECUTABLE, "555")];
  assert.equal(checkArchive(pack(least)), 5);

  for (const mode of ["644", "444", "744", "754", "111"]) {
    assertRefused(
      pack([...FOLDERS, INFO, withMode(EXECUTABLE, mode)]),
      `${EXECUTABLE}: the mode is ${mode}, and it needs at least 555`,
    );
  }
  for (const mode of ["555", "700", "750", "644"]) {
    const message = `${CONTENTS}/a/: the mode is ${mode}, and it needs at least 755`;
    assertEntryRefused(withMode(`${CONTENTS}/a/`, mode, "5"), message);
  }
  for (const mode of ["600", "640", "004"]) {
    assertEntryRefused(
      withMode(`${CONTENTS}/a`, mode),
      `${CONTENTS}/a: the mode is ${Number(mode)}, and it needs at least 444`,
    );
  }
});

test("rights_must_not_be_more_than_755", () => {
  const withMode = (name, mode, type = "0") =>
    entry(name, {
      type,
      content: type === "0" ? "x" : "",
      mode: `${mode.padStart(7, "0")}\0`,
    });
  const info = `${CONTENTS}/Info.plist`;

  // The most that is allowed.
  const most = [...FOLDERS, withMode(info, "755"), withMode(EXECUTABLE, "755")];
  assert.equal(checkArchive(pack(most)), 5);

  // Setuid, setgid, sticky, write for the group or for others, a higher bit.
  const more = ["4755", "2755", "1755", "775", "757", "777", "6755", "10755"];
  for (const mode of more) {
    assertRefused(
      pack([...FOLDERS, INFO, withMode(EXECUTABLE, mode)]),
      `${EXECUTABLE}: the mode is ${mode}, and it may have no more than 755`,
    );
    assertEntryRefused(
      withMode(`${CONTENTS}/a/`, mode, "5"),
      `${CONTENTS}/a/: the mode is ${mode}, and it may have no more than 755`,
    );
  }
  for (const mode of ["4644", "664", "646", "666"]) {
    assertEntryRefused(
      withMode(`${CONTENTS}/a`, mode),
      `${CONTENTS}/a: the mode is ${mode}, and it may have no more than 755`,
    );
  }
});

test("folder_must_come_before_what_is_in_it", () => {
  const info = `${CONTENTS}/Info.plist`;
  const rule = "its folder doesn't come before it";
  assertRefused(pack([INFO, PROGRAM]), `${info}: ${rule}`);
  assertRefused(pack(FOLDERS.slice(1)), `${CONTENTS}/: ${rule}`);
  assertRefused(pack([FOLDERS[0], INFO, FOLDERS[1]]), `${info}: ${rule}`);
  assertRefused(pack([FOLDERS[0], FOLDERS[1], PROGRAM]), `${EXECUTABLE}: ${rule}`);
  // A file is no folder, and the name must be exactly the same.
  assertEntryRefused(entry(`${info}/a`), `${info}/a: ${rule}`);
  assertEntryRefused(entry("signxline.app/contents/a"), `signxline.app/contents/a: ${rule}`);
});

test("bad_headers_are_refused", () => {
  const offset = Buffer.concat(GOOD).length;
  const name = `${CONTENTS}/a`;
  const wrongSum = entry(name);
  wrongSum[0] ^= 1;
  for (const [bad, reason] of [
    [wrongSum, "the checksum is wrong"],
    [Buffer.alloc(512, "x"), "the checksum is wrong"],
    [entry(name, { magic: "ustar " }), "the format is not ustar"],
    [entry(name, { magic: "\0" }), "the format is not ustar"],
    [entry(name, { size: "00000000008\0" }), "the size is not an octal number"],
    [entry(name, { size: "000000000000" }), "the size is not an octal number"],
    [entry(name, { size: "0000 000000\0" }), "the size is not an octal number"],
    [entry(name, { size: "\0" }), "the size is not an octal number"],
    // How GNU tar writes a size that is too large for this format.
    [entry(name, { size: `\x80${"\0".repeat(11)}` }), "the size is not an octal number"],
    [entry(name, { mode: "rwxr-xr\0" }), "the mode is not an octal number"],
    [entry(name, { mode: "00000755" }), "the mode is not an octal number"],
    [entry(name, { mode: "\0" }), "the mode is not an octal number"],
    [entry(Buffer.from([0xff])), "not valid UTF-8"],
  ]) {
    assertEntryRefused(bad, `the entry at byte ${offset}: ${reason}`);
  }
});

test("archive_must_be_whole", () => {
  const cutOff = "the archive is cut off";
  assertRefused(pack(GOOD, Buffer.alloc(0)), cutOff);
  assertRefused(pack(GOOD, Buffer.alloc(512)), cutOff);
  assertRefused(pack(GOOD, Buffer.alloc(1023)), cutOff);
  assertRefused(pack(GOOD, INFO.subarray(0, 100)), cutOff);
  assertRefused(gzipSync(Buffer.alloc(0)), cutOff);
  const content = `${EXECUTABLE}: the content is cut off`;
  assertRefused(pack(FOLDERS, PROGRAM.subarray(0, 1024)), content);
  assertRefused(pack(FOLDERS, PROGRAM.subarray(0, PROGRAM.length - 1)), content);
});

test("nothing_may_come_after_the_end", () => {
  const after = "there is something after the end of the archive";
  const more = entry(`${CONTENTS}/a`);
  assertRefused(pack(GOOD, Buffer.concat([END, more, END])), after);
  assertRefused(pack(GOOD, Buffer.concat([Buffer.alloc(512), more, END])), after);
  assertRefused(pack(GOOD, Buffer.concat([END, Buffer.from("x")])), after);
});

test("file_must_be_one_gzip_file", () => {
  const good = pack(GOOD);
  const short = "too short for a gzip file";
  assertRefused(Buffer.alloc(0), short);
  assertRefused(Buffer.from("x"), short);
  assertRefused(good.subarray(0, 17), short);

  const header = "not a gzip file with a plain header";
  assertRefused(Buffer.concat([...GOOD, END]), header);
  // With a name, as `gzip <file>` writes it.
  const flags = Buffer.from(good.subarray(0, 10));
  flags[3] = 8;
  assertRefused(Buffer.concat([flags, Buffer.from("a.tar\0"), good.subarray(10)]), header);

  const whole = /^not a whole gzip file: /;
  assertRefused(good.subarray(0, good.length - 10), whole);
  assertRefused(Buffer.concat([good.subarray(0, 10), Buffer.alloc(20, 0xff)]), whole);
  assertRefused(good.subarray(0, good.length - 1), "the end of the gzip file is cut off");

  // The updater would read the first part only, and Node's `gunzipSync` both.
  const second = "the gzip file has something after its first part";
  const parts = [gzipSync(Buffer.concat(GOOD.slice(0, 3))), pack(GOOD.slice(3))];
  assertRefused(Buffer.concat(parts), second);
  assertRefused(Buffer.concat([gzipSync(Buffer.alloc(0)), good]), second);
  assertRefused(Buffer.concat([good, gzipSync(Buffer.alloc(0))]), second);
  assertRefused(Buffer.concat([good, Buffer.alloc(512)]), second);
  assertRefused(Buffer.concat([good, Buffer.from("x")]), second);

  const changed = (fromEnd) => {
    const bytes = Buffer.from(good);
    bytes[bytes.length - fromEnd] ^= 1;
    return bytes;
  };
  assertRefused(changed(8), "the checksum of the gzip file is wrong");
  assertRefused(changed(4), "the length in the gzip file is wrong");
});

test("names_must_be_different", () => {
  const name = `${CONTENTS}/Info.plist`;
  assertEntryRefused(INFO, `${name}: the name is there twice`);
  // A folder is the same with and without its last `/`.
  const again = entry(CONTENTS, { type: "5" });
  assertEntryRefused(again, `${CONTENTS}: the name is there twice`);

  // The same for a Mac: another case, or an accent as a character of its own.
  const upper = `${CONTENTS}/INFO.plist`;
  assertEntryRefused(entry(upper), `${upper}: the name is there twice`);
  const lower = "signxline.app/contents/";
  assertEntryRefused(entry(lower, { type: "5" }), `${lower}: the name is there twice`);
  const [one, two] = ["ü", "Ü"].map((letter) => `${CONTENTS}/${letter}`);
  assertRefused(pack([...GOOD, entry(one), entry(two)]), `${two}: the name is there twice`);
});

test("app_must_be_in_the_archive", () => {
  const info = `${CONTENTS}/Info.plist`;
  for (const [entries, name, reason] of [
    [[], info, "there is no such file in the archive"],
    [[PROGRAM], info, "there is no such file in the archive"],
    [[INFO], EXECUTABLE, "there is no such file in the archive"],
    [[INFO, entry(EXECUTABLE)], EXECUTABLE, "the file is empty"],
    [[entry(info), PROGRAM], info, "the file is empty"],
    [[INFO, entry(EXECUTABLE, { type: "5" })], EXECUTABLE, "there is no such file in the archive"],
  ]) {
    assertRefused(pack([...FOLDERS, ...entries]), `${name}: ${reason}`);
  }
  assertRefused(pack([]), `${info}: there is no such file in the archive`);
});

test("name_with_a_prefix_is_read_whole", () => {
  // Both fields are full, so there is no zero at their end.
  const outer = `signxline.app/${"a".repeat(70)}`;
  const inner = "a".repeat(70);
  const prefix = `${outer}/${inner}`;
  assert.equal(prefix.length, 155);
  const name = "b".repeat(100);
  const long = entry(name, { prefix });
  const entries = [
    ...GOOD,
    entry(`${outer}/`, { type: "5" }),
    entry(`${inner}/`, { type: "5", prefix: outer }),
    long,
  ];
  assert.equal(checkArchive(pack(entries)), 8);
  assertRefused(pack([...entries, long]), `${prefix}/${name}: the name is there twice`);

  assertEntryRefused(
    entry("a", { prefix: "signxline.app/.." }),
    'signxline.app/../a: the name has the part ".."',
  );
  assertEntryRefused(
    entry("signxline.app/a", { prefix: "x" }),
    "x/signxline.app/a: the name doesn't start with signxline.app/",
  );
});

test("command_sets_the_exit_code", (t) => {
  const file = join(folder(t), "a.app.tar.gz");
  const run = (...args) => spawnSync(process.execPath, [SCRIPT, ...args], { encoding: "utf8" });

  writeFileSync(file, pack(GOOD));
  const good = run(file);
  assert.equal(good.stderr, "");
  assert.equal(good.stdout, "archive ok: 5 entries\n");
  assert.equal(good.status, 0);

  // One line, whatever the name is.
  writeFileSync(file, pack([...GOOD, entry("a\nb")]));
  const bad = run(file);
  assert.equal(bad.stderr, `${file}: a b: the name doesn't start with signxline.app/\n`);
  assert.equal(bad.stdout, "");
  assert.equal(bad.status, 1);

  rmSync(file);
  const missing = run(file);
  assert.ok(missing.stderr.startsWith(`${file}: ENOENT`), missing.stderr);
  assert.equal(missing.status, 1);

  for (const args of [[], [file, file, file]]) {
    const wrong = run(...args);
    assert.match(wrong.stderr, /^usage: /);
    assert.equal(wrong.status, 1);
  }
});

test("archive_must_have_all_of_the_app", (t) => {
  const dir = makeApp(t);
  const app = join(dir, "signxline.app");
  const file = join(dir, "a.app.tar.gz");
  const run = () => spawnSync(process.execPath, [SCRIPT, file, app], { encoding: "utf8" });
  const assertSame = (entries) => {
    assert.equal(checkArchive(pack(entries), listApp(app)), entries.length);
    writeFileSync(file, pack(entries));
    const result = run();
    assert.equal(result.stdout, `archive ok: ${entries.length} entries\n`);
    assert.equal(result.status, 0);
  };
  const assertDifferent = (entries, message) => {
    // Without the app, nothing is wrong with the archive.
    assert.equal(checkArchive(pack(entries)), entries.length);
    assert.throws(() => checkArchive(pack(entries), listApp(app)), { message });
    writeFileSync(file, pack(entries));
    const result = run();
    assert.equal(result.stderr, `${file}: ${message}\n`);
    assert.equal(result.status, 1);
  };

  writeFileSync(join(app, "Contents", "MacOS", "signxline-desktop"), "y".repeat(1000));
  assertSame(GOOD);

  const name = `${CONTENTS}/a`;
  const inArchive = [...GOOD, entry(name, { content: "x" })];
  const asFolder = [...GOOD, entry(`${name}/`, { type: "5" })];
  assertDifferent(inArchive, `${name}: in the archive, but not in the app`);
  assertDifferent(asFolder, `${name}: in the archive, but not in the app`);

  writeFileSync(join(dir, name), "x");
  assertSame(inArchive);
  assertDifferent(GOOD, `${name}: in the app, but not in the archive`);
  assertDifferent(asFolder, `${name}: a file on one side and a folder on the other`);
  writeFileSync(join(dir, name), "xy");
  assertDifferent(inArchive, `${name}: 1 bytes in the archive, but 2 in the app`);

  rmSync(join(dir, name));
  mkdirSync(join(dir, name));
  assertSame(asFolder);
  assertDifferent(GOOD, `${name}: in the app, but not in the archive`);

  rmSync(app, { recursive: true });
  const missing = run();
  assert.ok(missing.stderr.startsWith(`${app}: ENOENT`), missing.stderr);
  assert.equal(missing.stdout, "");
  assert.equal(missing.status, 1);
});

// macOS's app is never packed on Windows.
const onWindows = { skip: process.platform === "win32" };

// A made-up app in a folder with a space in its name. Returns that folder.
function makeApp(t) {
  const dir = join(folder(t), "the build");
  mkdirSync(join(dir, CONTENTS, "MacOS"), { recursive: true });
  writeFileSync(join(dir, CONTENTS, "Info.plist"), "<plist/>");
  writeFileSync(join(dir, EXECUTABLE), "a program");
  // Whatever the developer's umask is.
  for (const name of ["signxline.app", CONTENTS, `${CONTENTS}/MacOS`, EXECUTABLE]) {
    chmodSync(join(dir, name), 0o755);
  }
  chmodSync(join(dir, CONTENTS, "Info.plist"), 0o644);
  // Must not be packed.
  writeFileSync(join(dir, "other"), "x");
  return dir;
}

function runPack(dir, ...args) {
  return spawnSync("bash", [PACK, ...args], { cwd: dir, encoding: "utf8" });
}

test("packed_app_is_accepted", onWindows, (t) => {
  const dir = makeApp(t);
  for (const [app, out] of [
    [join(dir, "signxline.app"), join(dir, "a b.app.tar.gz")],
    [`${join(dir, "signxline.app")}/`, "c d.app.tar.gz"],
    ["signxline.app", "./e.app.tar.gz"],
    // Not an option, and not a file on another computer.
    ["./signxline.app/", "-f:g.app.tar.gz"],
  ]) {
    const result = runPack(dir, app, out);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stdout, "archive ok: 5 entries\n");
    const file = out.startsWith("/") ? out : join(dir, out);
    assert.equal(checkArchive(readFileSync(file)), 5);
  }
});

test("pack_refuses_an_app_with_apple_files", onWindows, (t) => {
  const dir = makeApp(t);
  writeFileSync(join(dir, CONTENTS, "._x"), "x");
  const out = join(dir, "a.app.tar.gz");
  const result = runPack(dir, "signxline.app", out);
  assert.ok(result.stderr.includes('a part of the name starts with "._"'), result.stderr);
  assert.notEqual(result.status, 0);
  assert.ok(!existsSync(out));
});

test("pack_refuses_an_app_with_a_symbolic_link", onWindows, (t) => {
  const dir = makeApp(t);
  symlinkSync("Info.plist", join(dir, CONTENTS, "link"));
  const out = join(dir, "a.app.tar.gz");
  const result = runPack(dir, "signxline.app", out);
  const message = `./signxline.app: ${CONTENTS}/link: neither a file nor a folder\n`;
  assert.equal(result.stderr, message);
  assert.notEqual(result.status, 0);
  assert.ok(!existsSync(out));
});

test("pack_finds_what_tar_left_out", onWindows, (t) => {
  const dir = makeApp(t);
  // A `tar` that leaves out a file and still reports success.
  const bin = join(dir, "bin");
  mkdirSync(bin);
  writeFileSync(join(bin, "tar"), '#!/bin/sh\nexec "$REAL_TAR" --exclude=left-out "$@"\n');
  chmodSync(join(bin, "tar"), 0o755);
  writeFileSync(join(dir, CONTENTS, "left-out"), "x");
  const which = spawnSync("bash", ["-c", "command -v tar"], { encoding: "utf8" });
  const out = join(dir, "a.app.tar.gz");
  const result = spawnSync("bash", [PACK, "signxline.app", out], {
    cwd: dir,
    encoding: "utf8",
    env: {
      ...process.env,
      PATH: `${bin}:${process.env.PATH}`,
      REAL_TAR: which.stdout.trim(),
    },
  });
  const message = `${CONTENTS}/left-out: in the app, but not in the archive\n`;
  assert.equal(result.stderr, `${out}: ${message}`);
  assert.notEqual(result.status, 0);
  assert.ok(!existsSync(out));
});

test("pack_refuses_wrong_arguments", onWindows, (t) => {
  const dir = makeApp(t);
  mkdirSync(join(dir, "other.app"));
  const before = readdirSync(dir);
  for (const args of [
    [],
    ["signxline.app"],
    ["signxline.app", "a.app.tar.gz", "b.app.tar.gz"],
    ["other.app", "a.app.tar.gz"],
    ["missing/signxline.app", "a.app.tar.gz"],
    ["other", "a.app.tar.gz"],
    ["signxline.app", "a.tar.gz"],
    ["", "a.app.tar.gz"],
    ["signxline.app", ""],
  ]) {
    const result = runPack(dir, ...args);
    assert.match(result.stderr, /^usage: /, args.join(" "));
    assert.equal(result.status, 1);
  }
  assert.deepEqual(readdirSync(dir), before);
});
