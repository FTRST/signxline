import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const SCRIPT = fileURLToPath(new URL("check-node.mjs", import.meta.url));

test("old_versions_are_refused", (t) => {
  // A copy of the script beside a package.json of its own.
  const dir = mkdtempSync(join(tmpdir(), "check-node-"));
  t.after(() => rmSync(dir, { recursive: true }));
  const script = join(dir, "release", "check-node.mjs");
  mkdirSync(join(dir, "release"));
  cpSync(SCRIPT, script);
  const run = (wanted) => {
    writeFileSync(join(dir, "package.json"), JSON.stringify({ engines: { node: wanted } }));
    const { status, stderr } = spawnSync(process.execPath, [script], { encoding: "utf8" });
    return { status, stderr };
  };

  const { node } = process.versions;
  const [major, minor] = node.split(".").map(Number);
  for (const wanted of [`>=${major}.${minor}`, `>=${major}.0`, `>=${major - 1}.${minor + 1}`]) {
    assert.deepEqual(run(wanted), { status: 0, stderr: "" }, wanted);
  }
  for (const wanted of [`>=${major}.${minor + 1}`, `>=${major + 1}.0`]) {
    const stderr = `this is Node ${node}, but the app needs ${wanted}\n`;
    assert.deepEqual(run(wanted), { status: 1, stderr });
  }
  for (const wanted of ["22", "^22.12", ">=22.12.0", ""]) {
    const stderr = `package.json: engines.node is not like ">=22.12": ${wanted}\n`;
    assert.deepEqual(run(wanted), { status: 1, stderr });
  }
});

test("real_version_is_readable", () => {
  const { status, stderr } = spawnSync(process.execPath, [SCRIPT], { encoding: "utf8" });
  assert.deepEqual({ status, stderr }, { status: 0, stderr: "" });
});
