import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { LANGUAGES, parsePins } from "./pins.mjs";

const read = path => readFileSync(new URL(path, import.meta.url), "utf8");

test("workflow_sources", () => {
  const { sources } = parsePins(read("../pins.toml"));
  const design = read("../../../docs/superpowers/specs/2026-12-26-signxline-plan-2.5-workflow-features-design.md");
  for (const lang of LANGUAGES) {
    const { repository, commit } = sources[lang];
    assert.equal(repository, "https://github.com/docusign/code-examples-" + lang);
    assert.ok(design.includes("code-examples-" + lang + " `" + commit + "`"));
  }
  const rows = text => text.split("\n").filter(line => /^\| eg0\d\d \|/.test(line));
  const expected = rows(design);
  assert.equal(expected.length, 8);
  assert.deepEqual(rows(read("../../../docs/compat/matrix.md")), expected);
});

test("identity runs independently of the numbered language reports", () => {
  const workflow = read("../../../.github/workflows/conformance.yml");
  assert.match(workflow, /"node","identity","selftest"/);
  assert.ok(workflow.includes("identity) make conformance-identity"));
  assert.ok(workflow.includes("matrix.task != 'identity'"));
  assert.match(parsePins(read("../pins.toml")).images.zeroauthy, /zeroauthy:1\.0\.0@sha256:[a-f0-9]{64}$/);
});
