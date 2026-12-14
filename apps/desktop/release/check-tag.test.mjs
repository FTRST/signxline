import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { checkTag } from "./check-tag.mjs";
import { isVersion, packageVersion } from "./lib/version.mjs";

const SCRIPT = fileURLToPath(new URL("check-tag.mjs", import.meta.url));
const REAL = readFileSync(new URL("../src-tauri/Cargo.toml", import.meta.url), "utf8");
const CARGO_TOML = '[package]\nname = "a"\nversion = "0.1.0"\n';

function run(...args) {
  return spawnSync(process.execPath, [SCRIPT, ...args], { encoding: "utf8" });
}

test("tag_must_match", () => {
  assert.equal(checkTag("desktop-v0.1.0", CARGO_TOML), "0.1.0");
  for (const tag of [
    "v0.1.0",
    "0.1.0",
    "desktop-0.1.0",
    "desktop-v0.1.1",
    "desktop-v0.1.0-rc1",
    "desktop-v0.1.0\n",
    " desktop-v0.1.0",
    "Desktop-v0.1.0",
    "refs/tags/desktop-v0.1.0",
    "desktop-v",
    "",
    undefined,
  ]) {
    assert.throws(() => checkTag(tag, CARGO_TOML), {
      message: `the tag is ${JSON.stringify(tag)}, expected desktop-v0.1.0`,
    });
  }
});

test("versions_are_three_plain_numbers", () => {
  for (const text of ["0.1.0", "0.0.0", "1.20.300"]) {
    assert.equal(isVersion(text), true, text);
  }
  for (const text of [
    "",
    "0.1",
    "0.1.0.0",
    "v0.1.0",
    "0.1.0-rc1",
    "0.1.0+1",
    "01.0.0",
    "0.01.0",
    "0.1.00",
    "0.1.0\n",
    " 0.1.0",
    "0.-1.0",
    "0.1.x",
    "٠.١.٠",
    undefined,
    null,
    0.1,
    ["0.1.0"],
  ]) {
    assert.equal(isVersion(text), false, JSON.stringify(text));
  }
});

test("version_is_read_from_the_package_section", () => {
  const before = '[dependencies.x]\nversion = "1.0.0"\n\n';
  const after = '\n[dependencies.y]\nversion = "2.0.0"\n';
  assert.equal(packageVersion(before + CARGO_TOML + after), "0.1.0");
  assert.equal(packageVersion((before + CARGO_TOML + after).replaceAll("\n", "\r\n")), "0.1.0");
  assert.equal(packageVersion(`${CARGO_TOML}rust-version = "1.94"\n`), "0.1.0");
  assert.equal(packageVersion('[package]\nversion="0.1.0" # A comment.'), "0.1.0");

  const withLine = (line) => `${before}[package]\nname = "a"\n${line}\n${after}`;
  const count = (number) => `the [package] section has ${number} versions instead of one`;
  for (const [text, message] of [
    ["", "there is no [package] section"],
    [before + after, "there is no [package] section"],
    [withLine(""), count(0)],
    [withLine('# version = "0.1.0"'), count(0)],
    [withLine('version = "0.1.0"\nversion = "0.1.0"'), count(2)],
    [withLine('version = "0.1.0"\n"version" = "0.1.1"'), count(2)],
    [withLine("version.workspace = true"), "not a version: version.workspace = true"],
    [withLine('version = "0.1.0-rc1"'), 'not a version: version = "0.1.0-rc1"'],
    [withLine('version = ""'), 'not a version: version = ""'],
    [withLine("version = 1"), "not a version: version = 1"],
  ]) {
    assert.throws(() => packageVersion(text), { message });
  }
});

test("real_file_has_a_version", () => {
  assert.equal(isVersion(packageVersion(REAL)), true);
});

test("command_prints_the_version_alone", () => {
  const version = packageVersion(REAL);
  const good = run(`desktop-v${version}`);
  assert.equal(good.stderr, "");
  assert.equal(good.stdout, `${version}\n`);
  assert.equal(good.status, 0);

  for (const tag of [`v${version}`, `desktop-v${version}\n`, ""]) {
    const bad = run(tag);
    assert.equal(
      bad.stderr,
      `check-tag: the tag is ${JSON.stringify(tag)}, expected desktop-v${version}\n`,
    );
    assert.equal(bad.stdout, "");
    assert.equal(bad.status, 1);
  }

  for (const args of [[], [`desktop-v${version}`, "x"]]) {
    const wrong = run(...args);
    assert.match(wrong.stderr, /^usage: /);
    assert.equal(wrong.stdout, "");
    assert.equal(wrong.status, 1);
  }
});

// This is about `isMain`, which all the scripts use.
const notOnWindows = { skip: process.platform === "win32" };

test("command_works_through_a_symbolic_link", notOnWindows, (t) => {
  const dir = mkdtempSync(join(tmpdir(), "check-tag-"));
  t.after(() => rmSync(dir, { recursive: true }));
  const real = (path) => fileURLToPath(new URL(path, import.meta.url));
  // With `--preserve-symlinks-main`, the script looks for its other files beside
  // the link.
  symlinkSync(real("../src-tauri"), join(dir, "src-tauri"));
  symlinkSync(real("."), join(dir, "linked"));
  mkdirSync(join(dir, "release"));
  symlinkSync(real("lib"), join(dir, "release", "lib"));
  symlinkSync(SCRIPT, join(dir, "release", "tag.mjs"));

  const version = packageVersion(REAL);
  for (const script of [join(dir, "linked", "check-tag.mjs"), join(dir, "release", "tag.mjs")]) {
    for (const options of [[], ["--preserve-symlinks-main"]]) {
      const start = (tag) =>
        spawnSync(process.execPath, [...options, script, tag], { encoding: "utf8" });
      const bad = start("v0");
      assert.equal(bad.stderr, `check-tag: the tag is "v0", expected desktop-v${version}\n`);
      assert.equal(bad.status, 1);
      const good = start(`desktop-v${version}`);
      assert.equal(good.stdout, `${version}\n`);
      assert.equal(good.status, 0);
    }
  }
});
