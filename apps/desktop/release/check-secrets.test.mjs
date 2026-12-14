import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const SCRIPT = fileURLToPath(new URL("check-secrets.mjs", import.meta.url));
// Not a secret, only a text that is easy to find.
const VALUE = "made-up-value";

function run(args, values = {}) {
  return spawnSync(process.execPath, [SCRIPT, ...args], {
    encoding: "utf8",
    env: { ...process.env, ...values },
  });
}

function missing(name) {
  return `the secret ${name} is missing or empty in this job's environment\n`;
}

test("secrets_that_are_there_pass", () => {
  const result = run(["TEST_ONE", "TEST_TWO"], { TEST_ONE: VALUE, TEST_TWO: "set" });
  assert.equal(result.stderr, "");
  assert.equal(result.stdout, "secrets ok: 2\n");
  assert.equal(result.status, 0);
});

test("each_missing_secret_is_named", () => {
  const names = ["TEST_ONE", "TEST_TWO", "TEST_THREE", "TEST_FOUR"];
  const values = { TEST_ONE: "", TEST_TWO: VALUE, TEST_THREE: " \n" };
  const result = run(names, values);
  assert.equal(result.stderr, ["TEST_ONE", "TEST_THREE", "TEST_FOUR"].map(missing).join(""));
  assert.equal(result.stdout, "");
  assert.equal(result.status, 1);
});

test("no_value_is_printed", () => {
  for (const [args, values] of [
    [["TEST_ONE"], { TEST_ONE: VALUE }],
    [["TEST_ONE", "TEST_TWO"], { TEST_ONE: VALUE }],
    // The value instead of the name.
    [[VALUE], {}],
    [["TEST_ONE", VALUE], { TEST_ONE: VALUE }],
    [[`--${VALUE}`], {}],
  ]) {
    const { stdout, stderr } = run(args, values);
    assert.notEqual(stdout + stderr, "");
    assert.ok(!(stdout + stderr).includes(VALUE), JSON.stringify(args));
  }
});

test("wrong_arguments_are_refused", () => {
  for (const args of [[], [""], ["test_one"], ["TEST ONE"], ["1TEST"], ["TEST_ONE=x"], ["--x"]]) {
    const result = run(args, { TEST_ONE: VALUE });
    assert.equal(result.stderr, "usage: node release/check-secrets.mjs <NAME>...\n");
    assert.equal(result.stdout, "");
    assert.equal(result.status, 1);
  }
});
