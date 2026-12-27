import assert from "node:assert/strict";
import test from "node:test";
import { commands } from "./test-track.mjs";

const packages = { app: ["slow", "quick", "new"], lib: ["one"], other: [] };
const tracks = {
  slow: { crate: "app", files: ["slow"] },
  app: { crates: ["app"] },
  rest: { crates: [] },
};

test("what no track names still runs", () => {
  assert.deepEqual(commands(packages, tracks), {
    slow: [["-p", "app", "--test", "slow"]],
    app: [
      ["-p", "app", "--lib", "--bins", "--examples", "--test", "quick", "--test", "new"],
      ["-p", "app", "--doc"],
    ],
    rest: [["--workspace", "--exclude", "app"]],
  });
});

test("crates that aren't divided run whole, together", () => {
  const both = { lib: { crates: ["lib", "other"] }, rest: { crates: [] } };
  assert.deepEqual(commands(packages, both).lib, [["-p", "lib", "-p", "other"]]);
});

test("a wrong list is an error", () => {
  const wrong = (changed) => () => commands(packages, { ...tracks, ...changed });
  assert.throws(wrong({ slow: { crate: "app", files: ["gone"] } }), /no test file gone/);
  assert.throws(wrong({ gone: { crates: ["gone"] } }), /no crate gone/);
  assert.throws(wrong({ again: { crate: "app", files: ["slow"] } }), /in slow and again/);
  assert.throws(wrong({ again: { crates: ["app"] } }), /in app and again/);
  assert.throws(wrong({ one: { crate: "lib", files: ["one"] } }), /other tests of lib/);
});
