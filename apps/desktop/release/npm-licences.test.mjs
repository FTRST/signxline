import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { ALLOWED, checkLockFile } from "./npm-licences.mjs";

const ROOT = { name: "app", version: "0.0.0", license: "Apache-2.0" };

function lockFile(packages) {
  return JSON.stringify({ lockfileVersion: 3, packages: { "": ROOT, ...packages } });
}

function rejectedPaths(packages) {
  return checkLockFile(lockFile(packages)).rejected.map(({ path }) => path);
}

// A made-up hash of the right form.
const INTEGRITY = `sha512-${"a".repeat(86)}==`;

// A package entry from the registry, with these fields.
function fromRegistry(fields) {
  const resolved = "https://registry.npmjs.org/a/-/a-1.0.0.tgz";
  return { resolved, integrity: INTEGRITY, ...fields };
}

// Whether a lock file with one package of this licence passes.
function passes(license) {
  const packages = { "node_modules/a": fromRegistry({ version: "1.0.0", license }) };
  return rejectedPaths(packages).length === 0;
}

// The reasons a lock file with this one package is rejected for.
function reasons(entry) {
  return checkLockFile(lockFile({ "node_modules/a": entry })).rejected.map(({ reason }) => reason);
}

test("the_list_is_that_of_deny", () => {
  const deny = readFileSync(new URL("../src-tauri/deny.toml", import.meta.url), "utf8");
  const allow = deny.match(/^allow = \[\n([^\]]*)\]/m);
  assert.ok(allow, "deny.toml has no allow list");
  const listed = [...allow[1].matchAll(/^\s*"([^"]+)",\s*$/gm)].map((match) => match[1]);
  assert.deepEqual([...ALLOWED], listed);
});

test("accepts_the_listed_licences", () => {
  for (const licence of [
    "Apache-2.0",
    "MIT",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "Zlib",
    "Unicode-3.0",
    "MPL-2.0",
    "0BSD",
    "CC0-1.0",
    "Apache-2.0 WITH LLVM-exception",
    "MIT OR GPL-3.0",
    "GPL-3.0 OR MIT",
    "(MIT AND Zlib)",
    // AND binds tighter than OR.
    "MIT OR GPL-3.0 AND GPL-2.0",
  ]) {
    assert.equal(passes(licence), true, licence);
  }
});

test("rejects_what_is_not_listed", () => {
  for (const licence of [
    "BlueOak-1.0.0",
    "GPL-3.0",
    "MIT AND GPL-3.0",
    "(MIT OR GPL-3.0) AND GPL-2.0",
    "MIT WITH LLVM-exception",
    "GPL-2.0 WITH Classpath-exception-2.0",
  ]) {
    assert.equal(passes(licence), false, licence);
  }
});

test("rejects_a_missing_or_unreadable_licence", () => {
  for (const licence of [
    undefined,
    null,
    { type: "MIT" },
    ["MIT"],
    "",
    "SEE LICENSE IN x",
    "UNLICENSED",
    "MIT OR",
    "MIT Zlib",
    "(MIT",
    "MIT)",
    "MIT OR SEE LICENSE IN x",
  ]) {
    assert.equal(passes(licence), false, JSON.stringify(licence));
  }
});

test("accepts_a_package_from_the_registry", () => {
  assert.deepEqual(reasons(fromRegistry({ version: "1.0.0", license: "MIT" })), []);
});

test("rejects_a_package_from_elsewhere", () => {
  for (const resolved of [
    undefined,
    null,
    42,
    ["https://registry.npmjs.org/a/-/a-1.0.0.tgz"],
    "http://registry.npmjs.org/a/-/a-1.0.0.tgz",
    "https://registry.npmjs.org.evil.example/a/-/a-1.0.0.tgz",
    "https://example.com/a/-/a-1.0.0.tgz",
    "git+https://github.com/x/y.git",
    "file:../x",
  ]) {
    const entry = fromRegistry({ version: "1.0.0", license: "MIT", resolved });
    const expected =
      resolved === undefined ? "no resolved address" : /^not from registry\.npmjs\.org: /;
    const [reason, ...more] = reasons(entry);
    assert.equal(more.length, 0, JSON.stringify(resolved));
    if (typeof expected === "string") {
      assert.equal(reason, expected);
    } else {
      assert.match(reason ?? "", expected, JSON.stringify(resolved));
    }
  }
});

test("rejects_a_missing_or_weak_integrity", () => {
  for (const integrity of [
    undefined,
    null,
    42,
    "sha1-2jmj7l5rSw0yVb/vlWAYkK/YBwk=",
    `sha256-${"a".repeat(43)}=`,
    "sha512-",
    "sha512-a",
    `sha512-${"a".repeat(85)}==`,
    "sha512-abc def",
    `${INTEGRITY}\n`,
  ]) {
    const entry = fromRegistry({ version: "1.0.0", license: "MIT", integrity });
    const expected = integrity === undefined ? "no sha512 integrity" : /^integrity is not sha512: /;
    const [reason, ...more] = reasons(entry);
    assert.equal(more.length, 0, JSON.stringify(integrity));
    if (typeof expected === "string") {
      assert.equal(reason, expected);
    } else {
      assert.match(reason ?? "", expected, JSON.stringify(integrity));
    }
  }
});

test("rejects_a_bad_source_before_the_licence", () => {
  const entry = fromRegistry({ version: "1.0.0", license: "GPL-3.0", resolved: "file:../x" });
  assert.deepEqual(reasons(entry), ['not from registry.npmjs.org: "file:../x"']);
});

test("counts_dev_and_optional_packages", () => {
  const bad = fromRegistry({ version: "1.0.0", license: "GPL-3.0" });
  const packages = {
    "node_modules/dev": { ...bad, dev: true },
    "node_modules/optional": { ...bad, optional: true },
    "node_modules/a/node_modules/nested": bad,
    "node_modules/link": { link: true, license: "MIT" },
    "node_modules/good": fromRegistry({ version: "1.0.0", license: "MIT" }),
  };
  assert.equal(checkLockFile(lockFile(packages)).checked, 5);
  assert.deepEqual(rejectedPaths(packages), [
    "node_modules/dev",
    "node_modules/optional",
    "node_modules/a/node_modules/nested",
    "node_modules/link",
  ]);
});

test("skips_only_the_root_package", () => {
  const bad = fromRegistry({ version: "1.0.0", license: "UNLICENSED" });
  const good = fromRegistry({ version: "1.0.0", license: "MIT" });
  assert.deepEqual(rejectedPaths({ "": bad, "node_modules/a": good }), []);
  assert.deepEqual(rejectedPaths({ "": bad, "packages/a": bad }), ["packages/a"]);
});

test("refuses_a_file_without_packages_or_of_another_version", () => {
  const packages = { "node_modules/a": fromRegistry({ version: "1.0.0", license: "MIT" }) };
  for (const text of [
    "",
    "{}",
    "null",
    JSON.stringify({ lockfileVersion: 3 }),
    JSON.stringify({ lockfileVersion: 3, packages: {} }),
    lockFile({}),
    JSON.stringify({ lockfileVersion: 2, packages }),
  ]) {
    assert.throws(() => checkLockFile(text), Error, text);
  }
});

test("command_sets_the_exit_code", (t) => {
  const dir = mkdtempSync(join(tmpdir(), "npm-licences-"));
  t.after(() => rmSync(dir, { recursive: true }));
  const script = fileURLToPath(new URL("npm-licences.mjs", import.meta.url));
  const file = join(dir, "package-lock.json");
  const run = (packages) => {
    writeFileSync(file, lockFile(packages));
    return spawnSync(process.execPath, [script, file], { encoding: "utf8" });
  };

  const good = run({ "node_modules/a": fromRegistry({ version: "1.0.0", license: "MIT" }) });
  assert.equal(good.status, 0, good.stderr);
  assert.equal(good.stderr, "");
  // Shows that the check ran: a script that does nothing exits with 0 too.
  assert.match(good.stdout, /1 packages/);

  const bad = run({
    "node_modules/a": fromRegistry({ version: "1.2.3", license: "GPL-3.0" }),
    "node_modules/b": fromRegistry({ version: "4.5.6" }),
  });
  assert.equal(bad.status, 1);
  const lines = bad.stderr.trimEnd().split("\n");
  assert.equal(lines.length, 2, bad.stderr);
  assert.match(lines[0], /^node_modules\/a 1\.2\.3: .*GPL-3\.0$/);
  assert.match(lines[1], /^node_modules\/b 4\.5\.6: no licence .*npm 9/);
});
