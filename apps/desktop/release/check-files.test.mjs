import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const SCRIPT = fileURLToPath(new URL("check-files.mjs", import.meta.url));
const ONE = "signxline_0.1.0_universal.dmg";
const TWO = "signxline_0.1.0_x64-setup.exe";

function hashOf(text) {
  return createHash("sha256").update(text).digest("hex");
}

// A folder with two files, whose content is their name.
function folder(t) {
  const dir = mkdtempSync(join(tmpdir(), "check-files-"));
  t.after(() => rmSync(dir, { recursive: true }));
  for (const name of [ONE, TWO]) {
    writeFileSync(join(dir, name), name);
  }
  return dir;
}

const GOOD = [ONE, hashOf(ONE), TWO, hashOf(TWO)];

function run(...args) {
  return spawnSync(process.execPath, [SCRIPT, ...args], { encoding: "utf8" });
}

function assertRefused(result, ...problems) {
  assert.equal(result.stderr, problems.map((problem) => `${problem}\n`).join(""));
  assert.equal(result.stdout, "");
  assert.equal(result.status, 1);
}

test("files_of_the_other_job_pass", (t) => {
  const result = run(folder(t), ...GOOD);
  assert.equal(result.stderr, "");
  assert.equal(result.stdout, `files ok: ${ONE}, ${TWO}\n`);
  assert.equal(result.status, 0);
});

test("replaced_file_is_refused", (t) => {
  const dir = folder(t);
  writeFileSync(join(dir, TWO), "other");
  const changed = (name, text) =>
    `${name}: the SHA-256 is ${hashOf(text)}, expected ${hashOf(name)}`;
  assertRefused(run(dir, ...GOOD), changed(TWO, "other"));
  // Both are named.
  writeFileSync(join(dir, ONE), "");
  assertRefused(run(dir, ...GOOD), changed(ONE, ""), changed(TWO, "other"));
});

test("other_files_in_the_folder_are_refused", (t) => {
  const dir = folder(t);
  assertRefused(run(dir, ONE, hashOf(ONE)), `${TWO}: must not be in ${dir}`);
  // Also one that the shell would not show.
  writeFileSync(join(dir, ".hidden"), "x");
  assertRefused(run(dir, ...GOOD), `.hidden: must not be in ${dir}`);
  rmSync(join(dir, ".hidden"));
  mkdirSync(join(dir, "folder"));
  assertRefused(run(dir, ...GOOD), `folder: must not be in ${dir}`);
});

test("missing_file_or_folder_is_refused", (t) => {
  const dir = folder(t);
  rmSync(join(dir, ONE));
  const file = run(dir, ...GOOD);
  assert.ok(file.stderr.startsWith(`${ONE}: ENOENT`), file.stderr);
  assert.equal(file.stdout, "");
  assert.equal(file.status, 1);

  const missing = join(dir, "missing");
  const none = run(missing, ...GOOD);
  assert.ok(none.stderr.startsWith(`${missing}: ENOENT`), none.stderr);
  assert.equal(none.status, 1);
});

test("folder_or_link_in_the_place_of_a_file_is_refused", (t) => {
  const dir = folder(t);
  rmSync(join(dir, TWO));
  mkdirSync(join(dir, TWO));
  assertRefused(run(dir, ...GOOD), `${TWO}: not a regular file`);

  // Windows lets only some users make links.
  if (process.platform !== "win32") {
    const outside = join(folder(t), TWO);
    rmSync(join(dir, TWO), { recursive: true });
    symlinkSync(outside, join(dir, TWO));
    assertRefused(run(dir, ...GOOD), `${TWO}: not a regular file`);
  }
});

// GitHub gives an empty text if a job didn't set its output.
test("missing_hash_is_refused", (t) => {
  const dir = folder(t);
  for (const hash of ["", "x", hashOf(TWO).toUpperCase(), ` ${hashOf(TWO)}`, `${hashOf(TWO)}0`]) {
    assertRefused(
      run(dir, ONE, hashOf(ONE), TWO, hash),
      `${TWO}: the expected SHA-256 is not one: ${JSON.stringify(hash)}`,
    );
  }
});

test("wrong_arguments_are_refused", (t) => {
  const dir = folder(t);
  for (const args of [
    [],
    [dir],
    [dir, ONE],
    [dir, ...GOOD, "x"],
    ["", ...GOOD],
    [dir, "", hashOf("")],
    [dir, "..", hashOf("")],
    [dir, `../${ONE}`, hashOf(ONE)],
    [dir, ONE, hashOf(ONE), ONE, hashOf(ONE)],
    [dir, "--other", ...GOOD],
  ]) {
    assertRefused(
      run(...args),
      "usage: node release/check-files.mjs <folder> <name> <sha256> [...]",
    );
  }
});
