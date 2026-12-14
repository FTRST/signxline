// The desktop app has its own deny.toml, because it is a workspace of its own.
// It must not become weaker than the root one.
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { test } from "node:test";

const ROOT = readFileSync(new URL("../../../deny.toml", import.meta.url), "utf8");
const DESKTOP = readFileSync(new URL("../src-tauri/deny.toml", import.meta.url), "utf8");

// The only difference: the platforms the app is shipped for.
const TARGETS = [
  "targets = [",
  '    "x86_64-unknown-linux-gnu",',
  '    "x86_64-pc-windows-msvc",',
  '    "aarch64-apple-darwin",',
  '    "x86_64-apple-darwin",',
  "]",
];

// The lines that aren't empty or a comment.
function settings(text) {
  return text.split(/\r?\n/).filter((line) => !/^\s*(#|$)/.test(line));
}

// Throws unless the desktop file is the root file with TARGETS at the end of
// its [graph] section.
function compare(root, desktop) {
  const expected = settings(root);
  const graph = expected.indexOf("[graph]");
  assert.notEqual(graph, -1, "the root deny.toml has no [graph] section");
  const next = expected.findIndex((line, index) => index > graph && line.startsWith("["));
  expected.splice(next === -1 ? expected.length : next, 0, ...TARGETS);
  assert.deepEqual(settings(desktop), expected);
}

// A copy of the text with one change. Fails if there is nothing to change.
function changed(text, from, to) {
  assert.ok(text.includes(from), `not in the file: ${from}`);
  return text.replace(from, () => to);
}

test("desktop_policy_is_the_root_policy_plus_targets", () => {
  compare(ROOT, DESKTOP);
});

// cargo-deny also reads licence exceptions from a file of their own, in the
// crate's folder or the nearest one above it.
test("there_is_no_file_with_exceptions", () => {
  const folders = ["../src-tauri/", "../", "../../", "../../../"];
  const names = [
    "deny.exceptions.toml",
    ".deny.exceptions.toml",
    ".cargo/deny.exceptions.toml",
    ".config/deny.exceptions.toml",
  ];
  for (const folder of folders) {
    for (const name of names) {
      const path = folder + name;
      assert.ok(!existsSync(new URL(path, import.meta.url)), `must not exist: ${path}`);
    }
  }
});

test("comments_and_blank_lines_do_not_count", () => {
  compare(ROOT, changed(DESKTOP, "[bans]", "# A comment.\n\n  # Another one.\n[bans]"));
  compare(ROOT, DESKTOP.replace(/\r?\n/g, "\r\n"));
});

test("any_other_difference_is_found", () => {
  const block = TARGETS.join("\n");
  const desktop = DESKTOP.replace(/\r\n/g, "\n");
  const copies = {
    "no targets": changed(desktop, block, ""),
    "empty targets": changed(desktop, block, "targets = []"),
    "one target less": changed(desktop, `${TARGETS[4]}\n`, ""),
    "one target more": changed(desktop, TARGETS[4], `${TARGETS[4]}\n    "wasm32-wasip1",`),
    "something else in the block": changed(desktop, TARGETS[4], `${TARGETS[4]}\n    { triple = "x" },`),
    "targets twice": changed(desktop, block, `${block}\n${block}`),
    "targets in another section": changed(changed(desktop, block, ""), "[bans]", `[bans]\n${block}`),
    "a setting after the block": changed(desktop, block, `${block}\nexclude = ["a"]`),
    "a setting on the last line of the block": changed(desktop, block, `${block} exclude = ["a"]`),
    "an ignored advisory": changed(desktop, "ignore = []", 'ignore = ["RUSTSEC-2000-0001"]'),
    "one licence more": changed(desktop, '    "MIT",', '    "MIT",\n    "GPL-3.0",'),
    "a weaker value": changed(desktop, 'unknown-git = "deny"', 'unknown-git = "allow"'),
    "a setting less": changed(desktop, 'wildcards = "deny"', ""),
    "a new section": `${desktop}\n[licenses.private]\nignore = true\n`,
  };
  for (const [name, copy] of Object.entries(copies)) {
    assert.throws(() => compare(ROOT, copy), assert.AssertionError, name);
  }
  // A change of the root file alone is found too.
  const root = changed(ROOT, '    "Zlib",', "");
  assert.throws(() => compare(root, DESKTOP), assert.AssertionError);
});
