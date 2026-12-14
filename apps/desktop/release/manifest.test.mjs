import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  appendFileSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  truncateSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { makeSigner } from "./lib/test-signer.mjs";
import { checkSums, MAX_BYTES, releaseFiles } from "./manifest.mjs";

const SCRIPT = fileURLToPath(new URL("manifest.mjs", import.meta.url));
const VERSION = "0.1.0";
const BASE = "https://example.com/releases/download/desktop-v0.1.0";
const NOTES = 'What is new:\n- "Quotes", a \\ and ü\n';
const FILES = releaseFiles(VERSION);

// Real signatures of made-up files, by the kind of the file.
const SIGNATURES = (() => {
  const dir = mkdtempSync(join(tmpdir(), "manifest-signatures-"));
  try {
    const signer = makeSigner();
    signer.newKey("test");
    const sign = (kind) => {
      const file = join(dir, FILES[kind]);
      writeFileSync(file, contentOf(kind));
      signer.sign("test", file, VERSION);
      return readFileSync(`${file}.sig`, "utf8");
    };
    return { app: sign("app"), exe: sign("exe"), deb: sign("deb") };
  } finally {
    rmSync(dir, { recursive: true });
  }
})();

// What a disk image has in its last 512 bytes.
function imageEnd() {
  const end = Buffer.alloc(512);
  end.write("koly");
  return end;
}

// Made up, except for what shows the kind of the file.
function contentOf(kind) {
  const text = Buffer.from(`the content of the ${kind}`);
  switch (kind) {
    case "dmg":
      return Buffer.concat([text, imageEnd()]);
    case "app":
      return Buffer.concat([Buffer.from([0x1f, 0x8b, 0x08, 0x00]), text]);
    case "exe":
      return Buffer.concat([Buffer.from("MZ"), text]);
    case "deb":
      return Buffer.concat([Buffer.from("!<arch>\ndebian-binary   "), text]);
    default:
      throw new Error(`no such kind: ${kind}`);
  }
}

// The folder of a whole release, and the file with its notes.
function release(t) {
  const root = mkdtempSync(join(tmpdir(), "manifest-"));
  t.after(() => rmSync(root, { recursive: true }));
  const dir = join(root, "files");
  mkdirSync(dir);
  for (const [kind, name] of Object.entries(FILES)) {
    writeFileSync(join(dir, name), contentOf(kind));
  }
  for (const [kind, signature] of Object.entries(SIGNATURES)) {
    writeFileSync(join(dir, `${FILES[kind]}.sig`), signature);
  }
  const notes = join(root, "notes.md");
  writeFileSync(notes, NOTES);
  return { dir, notes, manifest: join(dir, "latest.json"), sums: join(dir, "SHA256SUMS") };
}

// An option that is undefined is left out.
function run(options) {
  const args = Object.entries(options)
    .filter(([, value]) => value !== undefined)
    .flatMap(([name, value]) => [`--${name}`, value]);
  return spawnSync(process.execPath, [SCRIPT, ...args], { encoding: "utf8" });
}

function make({ dir, notes }, changes = {}) {
  return run({ version: VERSION, notes, "base-url": BASE, dir, ...changes });
}

function check({ dir, manifest }, changes = {}) {
  return run({ check: manifest, version: VERSION, "base-url": BASE, dir, ...changes });
}

function assertWorks(result) {
  assert.equal(result.stderr, "");
  assert.equal(result.status, 0);
  // Shows that something was done.
  assert.match(result.stdout, /^latest\.json .*\n$/);
}

function assertNothingWritten({ manifest, sums }) {
  assert.ok(!existsSync(manifest));
  assert.ok(!existsSync(sums));
}

function assertUsage(result) {
  assert.match(result.stderr, /^usage: /);
  assert.equal(result.stdout, "");
  assert.equal(result.status, 1);
}

test("manifest_has_the_four_entries", (t) => {
  const files = release(t);
  const before = new Date().toISOString();
  assertWorks(make(files));
  const after = new Date().toISOString();

  const text = readFileSync(files.manifest, "utf8");
  const manifest = JSON.parse(text);
  assert.ok(before <= manifest.pub_date && manifest.pub_date <= after, manifest.pub_date);
  const app = {
    signature: SIGNATURES.app,
    url: `${BASE}/signxline_0.1.0_universal.app.tar.gz`,
  };
  const expected = {
    version: VERSION,
    notes: NOTES,
    pub_date: manifest.pub_date,
    platforms: {
      "darwin-aarch64": app,
      "darwin-x86_64": app,
      "windows-x86_64": {
        signature: SIGNATURES.exe,
        url: `${BASE}/signxline_0.1.0_x64-setup.exe`,
      },
      "linux-x86_64": {
        signature: SIGNATURES.deb,
        url: `${BASE}/signxline_0.1.0_amd64.deb`,
      },
    },
  };
  // The order of the keys too.
  assert.equal(text, `${JSON.stringify(expected, null, 2)}\n`);
});

test("manifest_needs_every_file", (t) => {
  const signatures = Object.keys(SIGNATURES).map((kind) => `${FILES[kind]}.sig`);
  const names = [...Object.values(FILES), ...signatures];
  assert.equal(names.length, 7);
  for (const name of names) {
    const files = release(t);
    rmSync(join(files.dir, name));
    const missing = make(files);
    assert.ok(missing.stderr.startsWith(`${name}: ENOENT`), missing.stderr);
    assert.equal(missing.stderr.trimEnd().split("\n").length, 1, missing.stderr);
    assert.equal(missing.status, 1);

    writeFileSync(join(files.dir, name), "");
    const empty = make(files);
    assert.equal(empty.stderr, `${name}: the file is empty\n`);
    assert.equal(empty.status, 1);

    rmSync(join(files.dir, name));
    mkdirSync(join(files.dir, name));
    const isFolder = make(files);
    assert.equal(isFolder.stderr, `${name}: not a regular file\n`);
    assert.equal(isFolder.status, 1);
    assertNothingWritten(files);
  }

  // All missing ones are named.
  const files = release(t);
  for (const name of names) {
    rmSync(join(files.dir, name));
  }
  const result = make(files);
  const named = result.stderr.trimEnd().split("\n").map((line) => line.split(":")[0]);
  assert.deepEqual(named, names);
  assert.equal(result.status, 1);
  assertNothingWritten(files);
});

test("signatures_and_notes_must_be_readable", (t) => {
  const files = release(t);
  const signature = join(files.dir, `${FILES.exe}.sig`);
  writeFileSync(signature, `${SIGNATURES.exe}\n`);
  const result = make(files);
  assert.equal(
    result.stderr,
    `${FILES.exe}.sig: not a signature: it is not plain base64\n`,
  );
  assert.equal(result.status, 1);

  writeFileSync(signature, SIGNATURES.exe);
  writeFileSync(files.notes, Buffer.from([0x61, 0xff]));
  const notes = make(files);
  assert.equal(notes.stderr, `${files.notes}: not valid UTF-8\n`);
  assert.equal(notes.status, 1);
  assertNothingWritten(files);
});

test("sums_are_those_of_the_files", (t) => {
  const files = release(t);
  assertWorks(make(files));
  const expected = ["dmg", "app", "exe", "deb"].map((kind) => {
    const hash = createHash("sha256").update(contentOf(kind)).digest("hex");
    return `${hash}  ${FILES[kind]}\n`;
  });
  assert.equal(readFileSync(files.sums, "utf8"), expected.join(""));

  // Only Linux is sure to have the command.
  if (process.platform === "linux") {
    const { status } = spawnSync("sha256sum", ["-c", "SHA256SUMS"], { cwd: files.dir });
    assert.equal(status, 0);
  }
});

test("base_address_must_be_https", (t) => {
  const files = release(t);
  for (const [address, reason] of [
    ["http://example.com/a", "the address doesn't start with https:"],
    ["file:///a", "the address doesn't start with https:"],
    ["https://example.com/a?b", "the address has a query or a fragment"],
    ["https://example.com/a?", "the address has a query or a fragment"],
    ["https://example.com/a#b", "the address has a query or a fragment"],
    ["https://example.com/a#", "the address has a query or a fragment"],
    ["https://user@example.com/a", "the address has a user or a password"],
    ["https://:password@example.com/a", "the address has a user or a password"],
    ["example.com/a", "not an address"],
    ["", "not an address"],
    ["https://example.com/a b", "the address is not in its plain form"],
    ["https://example.com/a\n", "the address is not in its plain form"],
    ["https://example.com/a/../b", "the address is not in its plain form"],
    ["https://example.com/a//", "the address is not in its plain form"],
  ]) {
    const result = make(files, { "base-url": address });
    assert.equal(result.stderr, `--base-url: ${reason}\n`, address);
    assert.equal(result.status, 1);
    assertNothingWritten(files);
  }

  const urls = (address) => {
    assertWorks(make(files, { "base-url": address }));
    const { platforms } = JSON.parse(readFileSync(files.manifest, "utf8"));
    return Object.values(platforms).map(({ url }) => url);
  };
  assert.deepEqual(urls(`${BASE}/`), urls(BASE));
  assert.ok(urls(BASE).every((url) => url.startsWith(`${BASE}/signxline_`)));
  assert.deepEqual(urls("https://example.com/"), urls("https://example.com"));
  assert.equal(urls("https://example.com")[3], `https://example.com/${FILES.deb}`);
});

// Writes the manifest as the script does, after a change.
function rewrite(file, change) {
  const manifest = JSON.parse(readFileSync(file, "utf8"));
  change(manifest);
  writeFileSync(file, `${JSON.stringify(manifest, null, 2)}\n`);
}

test("manifest_check_accepts_its_own", (t) => {
  const files = release(t);
  assertWorks(make(files));
  assertWorks(check(files));
  assertWorks(check(files, { "base-url": `${BASE}/` }));

  rewrite(files.manifest, (manifest) => {
    manifest.notes = "Other notes";
    manifest.pub_date = "2020-02-29T01:02:03.004Z";
  });
  // The app never downloads the `.dmg`, so it needn't be there.
  rmSync(join(files.dir, FILES.dmg));
  rmSync(files.sums);
  const text = readFileSync(files.manifest, "utf8");
  const names = readdirSync(files.dir);
  assertWorks(check(files));
  assert.equal(readFileSync(files.manifest, "utf8"), text);
  assert.deepEqual(readdirSync(files.dir), names);
});

test("manifest_check_finds_each_change", (t) => {
  const files = release(t);
  assertWorks(make(files));
  const good = readFileSync(files.manifest, "utf8");
  const line = `line 2 is   "version": "0.1.1",, expected   "version": "0.1.0",\n`;

  // With the start of the message.
  const changes = {
    "the version": [(m) => (m.version = "0.1.1"), line],
    "an address": [(m) => (m.platforms["darwin-x86_64"].url += "x"), "line 12 is "],
    "a signature": [
      (m) => (m.platforms["windows-x86_64"].signature = SIGNATURES.deb),
      "line 15 is ",
    ],
    "one platform more": [
      (m) => (m.platforms["linux-aarch64"] = m.platforms["linux-x86_64"]),
      "line 21 is     },, expected     }\n",
    ],
    "one platform less": [(m) => delete m.platforms["linux-x86_64"], "line 17 is "],
    "one key more": [(m) => (m.other = 1), "line 22 is "],
    "notes that aren't a text": [(m) => (m.notes = 5), "the notes are not a text\n"],
    "no notes": [(m) => delete m.notes, "the notes are not a text\n"],
    "half a character": [(m) => (m.notes = "\ud800"), "the notes are not a text\n"],
  };
  for (const date of [
    null,
    5,
    "",
    "yesterday",
    "2026-12-03",
    "2026-12-03T00:00:00Z",
    "+010000-01-01T00:00:00.000Z",
    "-000001-01-01T00:00:00.000Z",
  ]) {
    changes[`the date ${date}`] = [(m) => (m.pub_date = date), "pub_date is not a date"];
  }
  for (const [name, [change, message]] of Object.entries(changes)) {
    writeFileSync(files.manifest, good);
    rewrite(files.manifest, change);
    const result = check(files);
    assert.ok(result.stderr.startsWith(`${files.manifest}: ${message}`), name + result.stderr);
    assert.equal(result.stdout, "", name);
    assert.equal(result.status, 1, name);
  }

  // What a JSON reader wouldn't see.
  const lines = good.split("\n");
  assert.equal(lines[1], '  "version": "0.1.0",');
  const twice = lines.toSpliced(1, 0, '  "version": "0.1.1",').join("\n");
  const swapped = lines.with(1, lines[2]).with(2, lines[1]).join("\n");
  assert.deepEqual(JSON.parse(twice), JSON.parse(good));
  assert.deepEqual(JSON.parse(swapped), JSON.parse(good));
  const texts = {
    "a key twice": [twice, line],
    "another order": [swapped, 'line 2 is   "notes": '],
    "no line end": [good.trimEnd(), "line 24 is missing, expected \n"],
    "one line more": [`${good}\n`, "line 25 is , expected missing\n"],
    "another form": [JSON.stringify(JSON.parse(good)), "line 1 is "],
    "not JSON": ["x", ""],
    "not an object": ["[]\n", "not an object\n"],
  };
  for (const [name, [text, message]] of Object.entries(texts)) {
    writeFileSync(files.manifest, text);
    const result = check(files);
    assert.ok(result.stderr.startsWith(`${files.manifest}: ${message}`), name + result.stderr);
    assert.equal(result.status, 1, name);
  }

  rmSync(files.manifest);
  const missing = check(files);
  assert.ok(missing.stderr.startsWith(`${files.manifest}: ENOENT`), missing.stderr);
  assert.equal(missing.status, 1);
});

test("manifest_check_needs_the_files", (t) => {
  const files = release(t);
  assertWorks(make(files));
  const text = readFileSync(files.manifest, "utf8");
  for (const kind of Object.keys(SIGNATURES)) {
    for (const name of [FILES[kind], `${FILES[kind]}.sig`]) {
      const path = join(files.dir, name);
      const content = readFileSync(path);
      rmSync(path);
      const result = check(files);
      assert.ok(result.stderr.startsWith(`${name}: ENOENT`), result.stderr);
      assert.equal(result.status, 1);
      writeFileSync(path, content);
    }
  }
  assertWorks(check(files));
  assert.equal(readFileSync(files.manifest, "utf8"), text);
});

test("limit_is_that_of_the_app", () => {
  const source = readFileSync(new URL("../src-tauri/src/update.rs", import.meta.url), "utf8");
  const limits = [...source.matchAll(/^const MAX_BYTES: u64 = ([\d_]+);\r?$/gm)];
  assert.equal(limits.length, 1);
  assert.equal(Number(limits[0][1].replaceAll("_", "")), MAX_BYTES);
});

test("file_that_the_app_would_stop_is_refused", (t) => {
  const tooLarge = (kind) =>
    `${FILES[kind]}: the file has 300000001 bytes, and the app takes at most 300000000\n`;
  for (const kind of Object.keys(SIGNATURES)) {
    const files = release(t);
    assertWorks(make(files));
    rmSync(files.sums);
    const path = join(files.dir, FILES[kind]);

    // The files have holes, so they take no space.
    truncateSync(path, MAX_BYTES);
    assertWorks(check(files));
    truncateSync(path, MAX_BYTES + 1);
    const checked = check(files);
    assert.equal(checked.stderr, tooLarge(kind));
    assert.equal(checked.status, 1);

    // The app never downloads the `.dmg`, so that one isn't in the list.
    const image = join(files.dir, FILES.dmg);
    truncateSync(image, MAX_BYTES + 1);
    appendFileSync(image, imageEnd());
    rmSync(files.manifest);
    const made = make(files);
    assert.equal(made.stderr, tooLarge(kind));
    assert.equal(made.status, 1);
    assertNothingWritten(files);
  }
});

const WRONG_KIND = {
  dmg: "the content is not that of a disk image",
  app: "the content is not that of a gzip file",
  exe: "the content is not that of a program for Windows",
  deb: "the content is not that of a Debian package",
};

test("file_of_another_kind_is_refused", (t) => {
  for (const kind of Object.keys(FILES)) {
    const others = Object.keys(FILES).filter((other) => other !== kind);
    const good = contentOf(kind);
    const broken = Buffer.from(good);
    broken[kind === "dmg" ? good.length - 512 : 0] ^= 1;
    const cutOff = kind === "dmg" ? good.subarray(-511) : good.subarray(0, 1);
    for (const content of [...others.map(contentOf), broken, cutOff]) {
      const files = release(t);
      assertWorks(make(files));
      rmSync(files.sums);
      writeFileSync(join(files.dir, FILES[kind]), content);
      const checked = check(files);
      if (kind === "dmg") {
        // The app never downloads it.
        assertWorks(checked);
      } else {
        assert.equal(checked.stderr, `${FILES[kind]}: ${WRONG_KIND[kind]}\n`);
        assert.equal(checked.status, 1);
      }

      rmSync(files.manifest);
      const made = make(files);
      assert.equal(made.stderr, `${FILES[kind]}: ${WRONG_KIND[kind]}\n`);
      assert.equal(made.status, 1);
      assertNothingWritten(files);
    }
  }
});

// The signature is good for this file and version, so nothing else could find it.
test("package_under_the_name_of_the_installer_is_refused", (t) => {
  const files = release(t);
  for (const end of ["", ".sig"]) {
    copyFileSync(join(files.dir, `${FILES.deb}${end}`), join(files.dir, `${FILES.exe}${end}`));
  }
  const result = make(files);
  assert.equal(result.stderr, `${FILES.exe}: ${WRONG_KIND.exe}\n`);
  assert.equal(result.status, 1);
  assertNothingWritten(files);
});

test("sums_are_compared_with_all_files", (t) => {
  const files = release(t);
  assertWorks(make(files));
  const compare = () => checkSums({ version: VERSION, dir: files.dir });
  assert.deepEqual(compare(), []);

  const good = readFileSync(files.sums, "utf8");
  for (const [index, name] of Object.values(FILES).entries()) {
    const path = join(files.dir, name);
    const content = readFileSync(path);
    writeFileSync(path, "x");
    const problems = compare();
    assert.equal(problems.length, 1);
    const expected = `SHA256SUMS: line ${index + 1} is ${good.split("\n")[index]}, expected `;
    assert.ok(problems[0].startsWith(expected), problems[0]);
    writeFileSync(path, content);
  }
  for (const text of ["", good.trimEnd(), `${good}x\n`, good.split("\n").slice(1).join("\n")]) {
    writeFileSync(files.sums, text);
    assert.equal(compare().length, 1, text);
  }
  rmSync(files.sums);
  assert.match(compare()[0], /^SHA256SUMS: ENOENT/);
});

test("wrong_arguments_are_refused", (t) => {
  const files = release(t);
  for (const name of ["version", "notes", "base-url", "dir"]) {
    assertUsage(make(files, { [name]: undefined }));
  }
  assertUsage(make(files, { other: "x" }));
  assertNothingWritten(files);

  const version = make(files, { version: "v0.1.0" });
  assert.equal(version.stderr, "--version: not a version: v0.1.0\n");
  assert.equal(version.status, 1);
  assertNothingWritten(files);

  assertWorks(make(files));
  for (const name of ["version", "base-url", "dir"]) {
    assertUsage(check(files, { [name]: undefined }));
  }
  assertUsage(check(files, { notes: files.notes }));
});
