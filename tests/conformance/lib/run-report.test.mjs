import assert from "node:assert/strict";
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { dockerInFront, harnessWith as fixture, start } from "./fixture.mjs";
import { SCENARIOS, USES, checkLogs, required, toMatrix, verdicts } from "./results.mjs";
import { assertGone, driver, harnessWith } from "./run-fixture.mjs";

test("the driver report keeps no secrets and cannot populate the matrix", async (t) => {
  const harness = await harnessWith(t, "node", "true");
  const run = start(harness, {}, "run", "13");
  const { status, out } = await run.ended;
  assert.match(out, /^node 13 .*: pass$/m, out);
  assert.equal(status, 0, out);
  assertGone(run, harness);

  const folder = join(harness.cache, "report");
  const report = JSON.parse(readFileSync(join(folder, "report.json"), "utf8"));
  assert.deepEqual([report.kind, report.mode, report.sources[0].added], ["partial", "dev", []]);
  assert.equal(report.cells.length, 1);
  assert.equal(report.cells[0].result, "pass");
  assert.throws(() => toMatrix(report, report.pins), /its kind is partial/);
  assert.deepEqual(checkLogs(report, folder), []);
  const log = readFileSync(join(folder, report.cells[0].runs[0].log), "utf8");
  assert.match(log, /^token <\[removed\]>, key <\[removed\]\n?>$/m, log);
  assert.match(log, /^base64 <\[removed\]=*>$/m);
  assert.ok(log.match(/^line <\[removed\]>$/gm).length > 10, log);
  assert.doesNotMatch(log, /^line <(?!\[removed\]>)/m);
  assert.match(log, /^opaque <\[removed\]> at the end$/m);
  assert.doesNotMatch(log, /q7Vd/);
  assert.match(log, /^Every check passed\.$/m);
});

test("a wrong answer of an example fails the run, and the other cells are still told", async (t) => {
  const wrong = '{ envelopes: [{ envelopeId: "11111111-8b86-4011-b42d-00c04fc964ff" }] }';
  const harness = await fixture(t, "node", driver(wrong));
  const { status, out } = await start(harness, {}, "run", null).ended;
  assert.match(out, /^node 13 .*FAILED: deleted, .*11111111-8b86-4011/m, out);
  assert.match(out, /^node 5 .*not run: scenario 1 didn't pass/m);
  assert.equal(status, 1);
  const report = JSON.parse(readFileSync(join(harness.cache, "report/report.json"), "utf8"));
  assert.deepEqual(report.cells.map(({ scenario }) => scenario), SCENARIOS.map((_, i) => i + 1));
  assert.deepEqual(verdicts(report, report.pins).filter(({ result }) => result === "pass"), []);
  const parts = SCENARIOS.flatMap((_, i) => USES[i + 1] ? [] : required(i + 1));
  assert.equal(readdirSync(join(harness.cache, "report/logs")).length, parts.length + report.own.length);
  assert.deepEqual(report.own.map(({ check, language, result }) => [check, language, result]), [
    ["settings", "node", "fail"], ["groups", "node", "fail"],
  ]);
});

test("a mistake of the harness in a scenario ends the run, and is no failure of the example", async (t) => {
  const harness = await harnessWith(t, "node", "true");
  const [marker, crasher] = [join(harness.dir, "marker"), join(harness.dir, "crash.mjs")];
  // Breaks the handler of the driver's end, and nothing after it.
  writeFileSync(crasher, `import { existsSync } from "node:fs";
    const { concat } = Buffer;
    Buffer.concat = (...args) => {
      if (Buffer.concat.broken || !existsSync(${JSON.stringify(marker)})) return concat(...args);
      Buffer.concat.broken = true;
      throw new Error("can't be joined");
    };`);
  const PATH = dockerInFront(harness.dir, `case "$*" in *"-node-1 driver 13 "*) sleep 1; touch '${marker}' ;; esac\nexec "$REAL" "$@"`);
  const run = start(harness, { PATH, NODE_OPTIONS: `--import=${crasher}` }, "run", null);
  const { status, out } = await run.ended;
  assert.match(out, /^FAILED  a mistake in the harness: Error: can't be joined$/m, out);
  assert.doesNotMatch(out, /^node \d+ \(/m);
  assert.ok(!existsSync(join(harness.cache, "report")));
  assert.equal(status, 1);
  assertGone(run, harness);
});

test("no key of the run is in an error that quotes it", async (t) => {
  const harness = await harnessWith(t, "node", "true");
  const PATH = dockerInFront(harness.dir, `if [ "$1" != compose ]; then exec "$REAL" "$@"; fi
    for file in server/master_key server/tls.key trust/app.key; do
      sed "s/^/$(basename $file) </; s/$/>/" "$RUN_DIR/$file"
    done >&2
    exit 1`);
  const run = start(harness, { PATH });
  const { status, out } = await run.ended;
  assert.equal(status, 1, out);
  const lines = out.match(/^.*(master_key|tls\.key|app\.key) <.*$/gm);
  assert.match(out, /master_key <\[removed\]>/);
  const shown = lines.filter((line) => !/<(\[removed\]|-----(BEGIN|END) [A-Z ]*KEY-----|.{1,5})>$/.test(line));
  assert.deepEqual(shown, []);
  assert.ok(lines.filter((line) => line.includes("[removed]")).length > 20, out);
  assertGone(run, harness);
});
