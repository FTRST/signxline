// CI hands off only report.json. run.mjs writes it through writeReport
// with the run's secrets. Check again for links and credentials before upload.
import assert from "node:assert/strict";
import { readFileSync, writeFileSync } from "node:fs";
import { SCENARIOS, check, checkLogs, isSettled, redact, verdicts } from "./results.mjs";

const read = file => JSON.parse(readFileSync(file, "utf8"));

export function joinReports(reports) {
  const first = reports[0];
  for (const report of reports) {
    assert.equal(report.mode, "dev");
    assert.equal(report.kind, "partial");
    assert.equal(report.image, first.image);
    assert.deepEqual(report.pins, first.pins);
  }
  const all = name => reports.flatMap(r => r[name] ?? []);
  return { ...first, sources: all("sources"), cells: all("cells"), own: all("own") };
}

export function checkProduction(report, image) {
  assert.equal(report.mode, "prod");
  assert.equal(report.image, image);
  const cells = verdicts(report);
  assert.deepEqual(cells.map(c => c.scenario), [1, 2, 3, 4, 5, 6, 7, 8]);
  assert.ok(cells.every(c => c.language === "node" && c.result === "pass"));
}

if (import.meta.main) {
  const [command, ...languages] = process.argv.slice(2);
  if (command === "compare") {
    const report = joinReports(languages.map(lang => read(`reports/report-${lang}.json`)));
    const { problems, compared } = check(report, { languages });
    assert.deepEqual(problems, []);
    assert.ok([21, SCENARIOS.length].includes(compared / languages.length));
    assert.ok(verdicts(report).every(isSettled));
    if (languages.length === 4) checkProduction(read("reports/report-prod.json"), report.image);
    console.log("Compared", compared, "cells");
  } else {
    const folder = "tests/conformance/.cache/report";
    const report = read(folder + "/report.json");
    assert.deepEqual(checkLogs(report, folder), []);
    const [task] = languages;
    if (task && task !== "prod" && task !== "arm") {
      assert.deepEqual(report.cells.map(c => [c.language, c.scenario]), SCENARIOS.map((_, i) => [task, i + 1]));
    }
    JSON.stringify(report, (_, value) => {
      if (typeof value === "string") assert.ok(redact(value) === value, "unredacted report");
      return value;
    });
    if (command === "weekly") {
      report.kind = "weekly";
      const cells = verdicts(report, report.pins).map(({ scenario, language, result }) => ({ scenario, language, result }));
      writeFileSync("cells.json", JSON.stringify(cells));
    }
    writeFileSync("report.json", JSON.stringify(report));
  }
}
