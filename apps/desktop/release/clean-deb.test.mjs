import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  chmodSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { cleanDeb } from "./clean-deb.mjs";

const SCRIPT = fileURLToPath(new URL("clean-deb.mjs", import.meta.url));
const LIBRARY = "usr/lib/signxline/gstreamer-1.0/libgsttauriasset.so";
const PROGRAM = "usr/bin/signxline-desktop";
const THIRD_PARTY = "usr/lib/signxline/THIRD-PARTY.txt";
const ICONS = "usr/share/icons/hicolor";
const NAME = "signxline_0.1.0_amd64.deb";

// Only Debian and its relatives have `dpkg-deb`, and only they make this package.
const onLinux = { skip: process.platform !== "linux" };

// `dpkg-deb` unpacks with the umask of whoever runs the tests.
process.umask(0o022);

const CONTENT = {
  [PROGRAM]: "program",
  [LIBRARY]: "x".repeat(200 * 1024 + 5),
  "usr/lib/signxline/RUST-STANDARD-LIBRARY.html": "<html/>",
  [THIRD_PARTY]: "texts",
  "usr/share/applications/signxline.desktop": "[Desktop Entry]",
  [`${ICONS}/128x128/apps/signxline-desktop.png`]: "1",
  [`${ICONS}/256x256@2/apps/signxline-desktop.png`]: "2",
  [`${ICONS}/32x32/apps/signxline-desktop.png`]: "3",
};

const DEPENDS = "Depends: libdbus-1-3, libwebkit2gtk-4.1-0, libgtk-3-0";
const FIELDS = [
  "Package",
  "Version",
  "Architecture",
  "Installed-Size",
  "Maintainer",
  "Section",
  "Priority",
  "Homepage",
  "Depends",
  "Description",
];

// All that Tauri writes, in its order.
function controlText(size) {
  return `Package: signxline
Version: 0.1.0
Architecture: amd64
Installed-Size: ${size}
Maintainer: signxline
Section: utils
Priority: optional
Homepage: https://example.com/signxline
${DEPENDS}
Description: A test
 This is its second line. Depends: nothing
`;
}

function dpkgDeb(...args) {
  const result = spawnSync("dpkg-deb", args, { encoding: "utf8" });
  assert.equal(result.status, 0, result.stderr);
  return result.stdout;
}

// Those of Tauri's packages, whatever the umask is.
function setModes(dir) {
  chmodSync(dir, 0o755);
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) {
      setModes(path);
    } else {
      chmodSync(path, 0o644);
    }
  }
}

// Makes a package like Tauri's. `change` gets its folder before it is packed. Without
// `isChecked`, dpkg-deb also packs a control file that it would refuse.
function makeDeb(t, { content = CONTENT, size = 1000, change = () => {}, isChecked = true } = {}) {
  const root = mkdtempSync(join(tmpdir(), "clean-deb-test-"));
  t.after(() => rmSync(root, { recursive: true }));
  const dir = join(root, "content");
  const write = (name, text) => {
    mkdirSync(dirname(join(dir, name)), { recursive: true });
    writeFileSync(join(dir, name), text);
  };
  const sums = Object.entries(content).map(([name, text]) => {
    write(name, text);
    return `${createHash("md5").update(text).digest("hex")}  ${name}\n`;
  });
  write("DEBIAN/md5sums", sums.join(""));
  write("DEBIAN/control", controlText(size));
  setModes(dir);
  if (content[PROGRAM]) {
    chmodSync(join(dir, PROGRAM), 0o755);
  }
  change(dir);
  const out = join(root, "out");
  mkdirSync(out);
  const file = join(out, NAME);
  const options = ["--root-owner-group", ...(isChecked ? [] : ["--nocheck"])];
  dpkgDeb(...options, "--build", dir, file);
  return { root, out, file };
}

// The options for a package with another text in this file. Its mode stays.
function edit(name, change) {
  return {
    change(dir) {
      const path = join(dir, name);
      writeFileSync(path, change(readFileSync(path, "utf8")));
    },
  };
}

// Exactly these problems are found, and nothing is changed.
function assertRefused(t, options, problems) {
  const { out, file } = makeDeb(t, options);
  const before = readFileSync(file);
  assert.deepEqual(cleanDeb(file), problems);
  assert.deepEqual(readFileSync(file), before);
  assert.deepEqual(readdirSync(out), [NAME]);
}

test("library_is_removed", onLinux, (t) => {
  const { root, out, file } = makeDeb(t);
  assert.deepEqual(cleanDeb(file), []);
  // Nothing else is left beside it.
  assert.deepEqual(readdirSync(out), [NAME]);

  const dir = join(root, "cleaned");
  dpkgDeb("--raw-extract", file, dir);
  const { [LIBRARY]: _, ...expected } = CONTENT;
  const listing = dpkgDeb("--contents", file);
  assert.ok(!listing.includes("gstreamer"), listing);
  for (const [name, text] of Object.entries(expected)) {
    assert.equal(readFileSync(join(dir, name), "utf8"), text);
  }
  const lines = listing.trimEnd().split("\n");
  assert.ok(lines.every((line) => / root\/root /.test(line)), listing);
  assert.equal(lines.filter((line) => !line.startsWith("d")).length, Object.keys(expected).length);
  assert.ok(lines.some((line) => line.startsWith("-rwxr-xr-x") && line.endsWith(PROGRAM)));
  for (const line of lines.filter((line) => !line.endsWith(PROGRAM))) {
    assert.match(line, /^(drwxr-xr-x|-rw-r--r--) /);
  }

  // The sums and the size fit, and the rest is as it was.
  const check = spawnSync("md5sum", ["--check", "--strict", "DEBIAN/md5sums"], {
    cwd: dir,
    encoding: "utf8",
  });
  assert.equal(check.status, 0, check.stderr);
  assert.equal(check.stdout.trimEnd().split("\n").length, Object.keys(expected).length);
  assert.equal(dpkgDeb("--field", file, "Installed-Size"), "800\n");
  assert.equal(dpkgDeb("--field", file, "Depends"), "libdbus-1-3, libwebkit2gtk-4.1-0, libgtk-3-0\n");
  assert.equal(readFileSync(join(dir, "DEBIAN/control"), "utf8"), controlText(800));
  assert.deepEqual(readdirSync(join(dir, "DEBIAN")).sort(), ["control", "md5sums"]);
});

test("other_content_is_refused", onLinux, (t) => {
  const { [LIBRARY]: _, ...without } = CONTENT;
  const { [THIRD_PARTY]: __, ...unlicensed } = CONTENT;
  const other = "usr/lib/signxline/other.so";
  for (const [options, ...problems] of [
    [{ content: without }, `${dirname(LIBRARY)}/ is missing`, `${LIBRARY} is missing`],
    [{ content: unlicensed }, `${THIRD_PARTY} is missing`],
    [{ content: { ...CONTENT, [other]: "x" } }, `${other} must not be there`],
    // Scripts in a package run as root.
    [
      {
        change(dir) {
          writeFileSync(join(dir, "DEBIAN/postinst"), "#!/bin/sh\n");
          chmodSync(join(dir, "DEBIAN/postinst"), 0o755);
        },
      },
      "DEBIAN/postinst must not be there",
    ],
    [{ change: (dir) => symlinkSync("/etc", join(dir, "usr/link")) }, "usr/link must not be there"],
    // Folders count too, also without a file.
    [{ change: (dir) => mkdirSync(join(dir, "usr/empty")) }, "usr/empty/ must not be there"],
    [
      { content: { ...CONTENT, "etc/other.conf": "x" } },
      "etc/ must not be there",
      "etc/other.conf must not be there",
    ],
  ]) {
    assertRefused(t, options, problems);
  }
});

test("links_in_the_place_of_files_are_refused", onLinux, (t) => {
  for (const [name, target] of [
    // One that leads to a file of the package, and one that leads out of it.
    [THIRD_PARTY, "RUST-STANDARD-LIBRARY.html"],
    [PROGRAM, "/bin/sh"],
  ]) {
    const change = (dir) => {
      rmSync(join(dir, name));
      symlinkSync(target, join(dir, name));
    };
    assertRefused(t, { change }, [`${name} is not a regular file`]);
  }
});

test("wrong_modes_are_refused", onLinux, (t) => {
  for (const [name, mode, problem] of [
    // Everybody would run it as root.
    [PROGRAM, 0o4755, "has the mode 4755, not 755"],
    [PROGRAM, 0o644, "has the mode 644, not 755"],
    [THIRD_PARTY, 0o600, "has the mode 600, not 644"],
    [THIRD_PARTY, 0o666, "has the mode 666, not 644"],
    ["usr/lib/signxline/", 0o777, "has the mode 777, not 755"],
  ]) {
    const change = (dir) => chmodSync(join(dir, name), mode);
    assertRefused(t, { change }, [`${name} ${problem}`]);
  }
});

test("wrong_control_fields_are_refused", onLinux, (t) => {
  const refused = (change, problems) =>
    assertRefused(t, { ...edit("DEBIAN/control", change), isChecked: false }, problems);
  const noLine = `DEBIAN/control doesn't have the line "${DEPENDS}"`;

  const more = "DEBIAN/control has a field of more than one line, or one after Description";

  for (const name of FIELDS) {
    const line = new RegExp(`^${name}: .*\\n`, "m");
    const problems = [
      // Its second line then belongs to another field, or a field comes after it.
      ...(name === "Description" ? [more] : []),
      ...(name === "Depends" ? [noLine] : []),
      `DEBIAN/control doesn't have ${name} exactly once`,
    ];
    refused((text) => text.replace(line, ""), problems);
    refused((text) => text.replace(line, (found) => found + found), problems);
  }

  for (const depends of [`${DEPENDS}, other`, "Depends: libgtk-3-0", `${DEPENDS} | other`]) {
    refused((text) => text.replace(DEPENDS, depends), [noLine]);
  }

  // The second line adds another package, although the first is as it should be.
  refused((text) => text.replace(DEPENDS, `${DEPENDS}\n , other`), [more]);
  refused((text) => text.replace(DEPENDS, `${DEPENDS}\n\t, other`), [more]);

  // These change what happens to the user's system.
  for (const name of [
    "Pre-Depends",
    "Recommends",
    "Conflicts",
    "Breaks",
    "Replaces",
    "Provides",
    "Essential",
    // For `dpkg`, this is the same as with a capital letter.
    "depends",
  ]) {
    refused((text) => `${name}: other\n${text}`, [`DEBIAN/control must not have ${name}`]);
  }

  // All problems are there, not only the first.
  const changeAll = (text) =>
    `Breaks: other\n${text}`.replace(DEPENDS, "Depends: other").replace(/^Section: .*\n/m, "");
  refused(changeAll, [
    noLine,
    "DEBIAN/control doesn't have Section exactly once",
    "DEBIAN/control must not have Breaks",
  ]);
});

test("wrong_lists_are_refused", onLinux, (t) => {
  const sums = "DEBIAN/md5sums doesn't fit the files";
  const firstLine = (text) => text.slice(0, text.indexOf("\n") + 1);
  for (const options of [
    edit("DEBIAN/md5sums", () => ""),
    edit("DEBIAN/md5sums", (text) => text.slice(firstLine(text).length)),
    edit("DEBIAN/md5sums", (text) => text + firstLine(text)),
    edit("DEBIAN/md5sums", (text) => `${text}${"0".repeat(32)}  usr/other\n`),
    edit("DEBIAN/md5sums", (text) => (text.startsWith("0") ? "1" : "0") + text.slice(1)),
    // The list is as it was, but not the file.
    edit(PROGRAM, () => "another program"),
    edit(LIBRARY, (text) => `${text}x`),
  ]) {
    assertRefused(t, options, [sums]);
  }

  // The library alone has 200 kilobytes.
  assertRefused(t, { size: 200 }, [`${NAME}: DEBIAN/control has no Installed-Size that fits`]);
});

test("command_sets_the_exit_code", onLinux, (t) => {
  const run = (...args) => spawnSync(process.execPath, [SCRIPT, ...args], { encoding: "utf8" });
  const { out, file } = makeDeb(t);
  const good = run(file);
  assert.equal(good.stderr, "");
  assert.match(good.stdout, /^package ok: signxline_0\.1\.0_amd64\.deb, /);
  assert.equal(good.status, 0);

  // It isn't what the bundler makes any more.
  const again = run(file);
  assert.equal(again.stderr, `${dirname(LIBRARY)}/ is missing\n${LIBRARY} is missing\n`);
  assert.equal(again.stdout, "");
  assert.equal(again.status, 1);

  writeFileSync(join(out, "bad.deb"), "not a package");
  for (const bad of ["bad.deb", "missing.deb", "missing/a.deb"]) {
    const result = run(join(out, bad));
    assert.equal(result.stderr.trimEnd().split("\n").length, 1, result.stderr);
    assert.equal(result.status, 1);
  }
  assert.deepEqual(readdirSync(out).sort(), ["bad.deb", NAME]);

  for (const args of [[], [file, file], ["--x", file], [""]]) {
    const result = run(...args);
    assert.match(result.stderr, /^usage: /);
    assert.equal(result.status, 1);
  }
});
