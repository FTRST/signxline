import assert from "node:assert/strict";
import { test } from "node:test";
import { LANGUAGES } from "./pins.mjs";
import { required, SCENARIOS } from "./results.mjs";
import { suiteTests, validate, orderOf, ownOf, runOwn, runParts } from "./sealed.mjs";

test("suite counts only successful tests and rejects empty or skipped output", () => {
  const pass = '{"name":"send","result":"pass"}';
  assert.deepEqual(suiteTests(pass, 0), ["send"]);
  for (const text of ["", pass.replace("pass", "skip"), pass + "\n{}"]) {
    assert.throws(() => suiteTests(text, 0));
  }
  assert.throws(() => suiteTests(pass, 1));
});

test("production stops at eight and a single dependent gets its source", () => {
  assert.deepEqual(orderOf(undefined, true), [1, 2, 3, 4, 5, 6, 7, 8]);
  assert.deepEqual(orderOf("9"), [10, 9]);
});

test("both validators must pass at the requested level, veraPDF is informational", async () => {
  const lines = ["pyhanko", "dss"].map(validator => JSON.stringify({ validator, level: "B-T", verdict: "pass" }));
  const check = (output, level = "B-T") => validate("file", "dir", level, () => {}, async program => {
    if (program.endsWith("verapdf.sh")) throw new Error("unavailable");
    return { status: 0, stdout: output };
  });
  assert.equal((await check(lines.join("\n"))).verapdf, "unavailable");
  await assert.rejects(check(lines[0]));
  await assert.rejects(check(lines.join("\n"), "B-B"));
  await assert.rejects(check(lines.join("\n").replace("pass", "fail")));
});

test("a failed veraPDF verdict is kept even when the seal fails", async () => {
  const execute = async program => program.endsWith("verapdf.sh")
    ? { status: 1, stdout: '{"validator":"verapdf","verdict":"fail"}' }
    : { status: 2, stdout: "" };
  await assert.rejects(validate("file", "dir", "B-T", () => {}, execute),
    error => error.verapdf === "fail");
});

test("the full schedule runs 32 signed files, with suites once per cell", () => {
  const parts = orderOf().flatMap(number => required(number).map(part => ({ ...part, number })));
  assert.deepEqual(parts.filter(part => part.part === "suite").map(part => part.number), [1, 2, 10]);
  const files = parts.filter(part => part.level);
  assert.equal(files.length * LANGUAGES.length, 32);
  for (const level of ["B-B", "B-T"]) {
    assert.deepEqual(files.filter(part => part.level === level).map(part => part.number), [1, 2, 10, 11]);
  }
});

test("a failure on the first server blocks dependents even when the second signs", async () => {
  const cells = [1, 5].map(scenario => ({
    cell: { scenario, language: "node", result: "pass", runs: [] }, logs: [],
  }));
  const calls = [];
  async function perform(number, part, envelopes) {
    calls.push([number, part.part, part.level]);
    envelopes.set(number, {});
    return { entry: { ...part, result: part.level === "B-B" ? "fail" : "pass" }, reason: "bad seal" };
  }
  await runParts(cells.slice(0, 1), "B-B", perform, () => {});
  await runParts(cells, "B-T", perform, () => {});
  assert.deepEqual(calls, [[1, "driver", "B-B"], [1, "suite", null], [1, "driver", "B-T"]]);
  assert.deepEqual(cells.map(item => item.cell.result), ["fail", "not_run"]);
});

test("the combined pages must contain this envelope's documents and certificate", async () => {
  const { checkPages } = await import("./sealed.mjs");
  const pages = { combined: ["Agreement", "ID ab-cd"], certificate: ["ID ab-cd"], 1: ["Agreement"] };
  checkPages(pages, ["1"], "ab-cd");
  for (const combined of [["Other", "ID ab-cd"], ["Agreement", "ID ef-gh"]]) {
    assert.throws(() => checkPages({ ...pages, combined }, ["1"], "ab-cd"), /wrong sealed envelope/);
  }
});

test("unpause runs after pause even when requested alone", () => {
  assert.deepEqual(orderOf("16"), [15, 16]);
  assert.deepEqual(orderOf().slice(13), SCENARIOS.slice(13).map((_, i) => i + 14));
  assert.deepEqual(orderOf("35"), [34, 35]);
  for (const n of [30, 31, 32, 36]) assert.deepEqual(orderOf(String(n)), [29, n]);
});

test("a faulty example is kept as such, and nothing else is", async () => {
  for (const result of ["faulty", "fail"]) {
    const item = { cell: { scenario: 16, language: "node", result: "pass", reason: "", runs: [] }, logs: [] };
    const paused = { cell: { scenario: 15, language: "node", result: "pass", reason: "", runs: [] }, logs: [] };
    await runParts([paused, item], null, async (number, _, envelopes) => {
      envelopes.set(number, {});
      return { entry: { result: number === 16 ? result : "pass" }, reason: "why", text: "" };
    }, () => {});
    assert.equal(item.cell.result, result);
    assert.equal(item.cell.reason, "why");
  }
});

test("our own checks run in a whole run or alone, never with one example or in prod", async () => {
  assert.deepEqual([ownOf(), ownOf("settings"), ownOf("9"), ownOf(undefined, true)], [["settings", "groups"], ["settings"], [], []]);
  assert.deepEqual(orderOf("settings"), []);
  const item = () => ({ cell: { check: "settings", language: "node", result: "pass", reason: "", runs: [] }, logs: [] });
  const [failed, skipped] = [item(), item()];
  await runOwn([failed], async (check) => ({ entry: { result: "fail" }, reason: `no ${check}`, text: "" }), () => {});
  assert.deepEqual([failed.cell.result, failed.cell.reason, failed.logs.length], ["fail", "no settings", 1]);
  await runOwn([skipped], null, () => {});
  assert.equal(skipped.cell.result, "not_run");
});
