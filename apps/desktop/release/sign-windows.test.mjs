// When the maintainer adds the provider's call, the tests that expect no provider change
// with it.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const SCRIPT = fileURLToPath(new URL("sign-windows.ps1", import.meta.url));
const TEXT = readFileSync(SCRIPT, "utf8");

// The lines that do something.
const CODE = TEXT.split(/\r?\n/).filter((line) => line !== "" && !line.startsWith("#"));

test("script_ends_with_an_error", () => {
  assert.equal(CODE.at(-1), 'Stop-WithError "no signing provider is configured"');
  // The only way to end it is the one in that function.
  assert.deepEqual(CODE.filter((line) => /\b(exit|return)\b/i.test(line)), ["  exit 1"]);
});

test("script_is_readable_for_the_old_powershell", () => {
  assert.match(TEXT, /^[\t\r\n\x20-\x7e]*$/);
});

// Windows' own one, which the bundler calls, or the newer one, which Linux can have too.
const POWERSHELL = ["powershell", "pwsh"].find((program) => {
  const { status } = spawnSync(program, ["-NoProfile", "-NonInteractive", "-Command", "exit 0"]);
  return status === 0;
});
const skip = POWERSHELL === undefined ? "there is no PowerShell" : false;

test("script_refuses_to_sign", { skip }, (t) => {
  const dir = mkdtempSync(join(tmpdir(), "sign-windows-"));
  t.after(() => rmSync(dir, { recursive: true }));
  const file = join(dir, "an app.exe");
  writeFileSync(file, "MZ");
  const missing = join(dir, "missing.exe");
  const usage = "usage: powershell -File release/sign-windows.ps1 <file>";

  for (const [args, message] of [
    [[file], "no signing provider is configured"],
    [[missing], `there is no such file: ${missing}`],
    [[dir], `there is no such file: ${dir}`],
    [[], usage],
    [[file, file], usage],
  ]) {
    // As in tauri.release.conf.json.
    const options = ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass"];
    const result = spawnSync(POWERSHELL, [...options, "-File", SCRIPT, ...args], {
      encoding: "utf8",
    });
    assert.equal(result.stderr.trimEnd(), `sign-windows.ps1: ${message}`);
    assert.equal(result.stdout, "");
    assert.equal(result.status, 1);
  }
  assert.equal(readFileSync(file, "utf8"), "MZ");
});
