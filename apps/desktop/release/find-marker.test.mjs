import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { hasMarker, MARKER } from "./find-marker.mjs";

const SCRIPT = fileURLToPath(new URL("find-marker.mjs", import.meta.url));

function folder(t) {
  const dir = mkdtempSync(join(tmpdir(), "find-marker-"));
  t.after(() => rmSync(dir, { recursive: true }));
  return dir;
}

function run(...args) {
  return spawnSync(process.execPath, [SCRIPT, ...args], { encoding: "utf8" });
}

function wrong(found, expected) {
  return `the marker of the update test is ${found}, and it must be ${expected}`;
}

test("marker_is_that_of_the_app", () => {
  const source = readFileSync(new URL("../src-tauri/src/update.rs", import.meta.url), "utf8");
  const markers = [...source.matchAll(/^const MARKER: &str = "(.*)";\r?$/gm)];
  assert.deepEqual(markers.map((match) => match[1]), [MARKER]);
});

test("script_does_not_find_itself", () => {
  assert.equal(hasMarker(SCRIPT), false);
});

test("marker_is_found_in_any_place", (t) => {
  const file = join(folder(t), "app");
  const piece = 64;
  // Every place, so also every way in which it can be cut by the end of a piece.
  for (let before = 0; before <= 3 * piece; before++) {
    for (const after of [0, 1, piece]) {
      writeFileSync(file, "x".repeat(before) + MARKER + "x".repeat(after));
      assert.equal(hasMarker(file, piece), true, `${before} bytes before it, ${after} after it`);
    }
  }
  // With pieces that are shorter than the marker.
  for (const short of [1, 2, MARKER.length - 1, MARKER.length]) {
    writeFileSync(file, `xxxxx${MARKER}x`);
    assert.equal(hasMarker(file, short), true, `pieces of ${short}`);
  }
});

test("marker_is_found_across_two_real_pieces", (t) => {
  const file = join(folder(t), "app");
  const piece = 1024 * 1024;
  const bytes = Buffer.alloc(2 * piece + 100);
  bytes.write(MARKER, piece - 10);
  writeFileSync(file, bytes);
  assert.equal(hasMarker(file), true);
  bytes[piece] ^= 1;
  writeFileSync(file, bytes);
  assert.equal(hasMarker(file), false);
});

test("parts_of_the_marker_are_not_enough", (t) => {
  const file = join(folder(t), "app");
  const [first, second] = [MARKER.slice(0, 10), MARKER.slice(10)];
  for (const text of [
    "x",
    MARKER.slice(1),
    MARKER.slice(0, -1),
    `${first}x${second}`,
    second + first,
    MARKER.toUpperCase(),
    // What is left of an earlier piece must not be read again.
    `${first}${"x".repeat(60)}${second}`,
  ]) {
    writeFileSync(file, text);
    for (const piece of [1, 7, 10, 16, 64, undefined]) {
      assert.equal(hasMarker(file, piece), false, `${text}, pieces of ${piece}`);
    }
  }
});

test("command_compares_with_what_is_expected", (t) => {
  const dir = folder(t);
  const [withIt, without] = [join(dir, "with"), join(dir, "without")];
  writeFileSync(withIt, `x${MARKER}x`);
  writeFileSync(without, "x");

  for (const [expect, file] of [
    ["present", withIt],
    ["absent", without],
  ]) {
    const good = run("--expect", expect, file);
    assert.equal(good.stderr, "");
    assert.equal(good.stdout, `marker ${expect}, as expected: ${file}\n`);
    assert.equal(good.status, 0);
  }
  // One good file doesn't hide a bad one.
  const absent = run("--expect", "absent", without, withIt);
  assert.equal(absent.stderr, `${withIt}: ${wrong("present", "absent")}\n`);
  assert.equal(absent.status, 1);
  const present = run("--expect", "present", without, withIt);
  assert.equal(present.stderr, `${without}: ${wrong("absent", "present")}\n`);
  assert.equal(present.status, 1);
});

test("file_that_cannot_be_searched_is_an_error", (t) => {
  const dir = folder(t);
  const missing = join(dir, "missing");
  const empty = join(dir, "empty");
  const isFolder = join(dir, "folder");
  writeFileSync(empty, "");
  mkdirSync(isFolder);
  for (const expect of ["present", "absent"]) {
    for (const [file, message] of [
      [missing, "ENOENT"],
      [empty, "the file is empty\n"],
      [isFolder, "not a regular file\n"],
    ]) {
      const result = run("--expect", expect, file);
      assert.ok(result.stderr.startsWith(`${file}: ${message}`), result.stderr);
      assert.equal(result.stdout, "");
      assert.equal(result.status, 1);
    }
  }
});

test("wrong_arguments_are_refused", (t) => {
  const file = join(folder(t), "app");
  writeFileSync(file, "x");
  for (const args of [
    [],
    [file],
    ["--expect", "absent"],
    ["--expect", "other", file],
    ["--expect", "", file],
    ["--expect", "absent", "--expect", "absent", file],
    ["--other", "absent", file],
  ]) {
    const result = run(...args);
    assert.match(result.stderr, /^usage: /);
    assert.equal(result.stdout, "");
    assert.equal(result.status, 1);
  }
});
