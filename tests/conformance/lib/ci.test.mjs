import assert from "node:assert/strict";
import test from "node:test";
import { pathToFileURL } from "node:url";
import { readFileSync } from "node:fs";
import { SCENARIOS, isSettled } from "./results.mjs";

const read = path => readFileSync(new URL(path, import.meta.url), "utf8");

test("self-test rejects a missing failure, a wrong reason and a broken run", async () => {
  const { rejected } = await import("../selftest.mjs");
  assert.ok(rejected(1, "FAILED  wrong ID", /FAILED  wrong ID/));
  for (const code of [0, 2, 3, null]) assert.ok(!rejected(code, "FAILED  wrong ID", /FAILED  wrong ID/));
  assert.ok(!rejected(1, "FAILED  other", /FAILED  wrong ID/));
});

test("weekly issue accepts only known cells", () => {
  const script = read("../../../.github/workflows/conformance-weekly.yml");
  const body = script.match(/const COUNT = [\s\S]*?\n          \}/)[0];
  const validate = Function(body + "\nreturn validate")();
  const cell = { language: "node", scenario: 5, result: "fail" };
  validate([cell, { ...cell, scenario: SCENARIOS.length, result: "not_offered" }], "node");
  validate([{ ...cell, scenario: "settings" }, { ...cell, scenario: "groups" }], "node");
  assert.throws(() => validate([{ ...cell, language: "java", scenario: "groups" }], "java"));
  validate([{ language: "php", scenario: "smoke", result: "pass" }], "php");
  for (const change of [{ scenario: SCENARIOS.length + 1 }, { scenario: "1" }, { scenario: "smoke" }, { language: "@all" }, { result: "bad" }, { log: "extra" }]) {
    assert.throws(() => validate([{ ...cell, ...change }], "node"));
  }
  assert.throws(() => validate([{ language: "php", scenario: 1, result: "pass" }], "php"));
});

test("the weekly report keeps a checked refusal separate from passes", async () => {
  const { weeklyCells } = await import("./weekly.mjs");
  const { parsePins } = await import("./pins.mjs");
  const pins = parsePins(read("../pins.toml"));
  const { commit, added } = pins.sources.node;
  const cell = { scenario: 33, language: "node", result: "not_offered" };
  const run = { part: "driver", level: null, result: cell.result, log: "logs/example.txt", seconds: 1 };
  const report = { pins, sources: [{ language: "node", commit, added }], cells: [{ ...cell, runs: [run] }] };
  assert.deepEqual(weeklyCells(report), [cell]);
  assert.ok(weeklyCells(report).every(isSettled));
  run.result = "pass";
  assert.equal(weeklyCells(report)[0].result, "fail");
});

test("CI joins reports from only one image", async () => {
  const { joinReports } = await import("./ci.mjs");
  const report = language => ({ mode: "dev", kind: "partial", image: "id", sources: [{ language }], cells: [{ language }] });
  const a = report("node"), b = report("java");
  assert.equal(joinReports([a,b]).cells.length, 2);
  assert.throws(() => joinReports([a, { ...b, image: "other" }]));
  assert.throws(() => joinReports([a, { ...b, mode: "prod" }]));
});

test("weekly recipes use the selected SDK and commit for every language", async t => {
  const { update } = await import("./weekly.mjs");
  const { parsePins, CLIENTS, LANGUAGES } = await import("./pins.mjs");
  const { cpSync, mkdtempSync, rmSync } = await import("node:fs");
  const cwd = process.cwd();
  const dir = mkdtempSync("weekly-test-");
  t.after(() => {
    process.chdir(cwd);
    rmSync(dir, { recursive: true, force: true });
  });
  for (const path of ["pins.toml", ...LANGUAGES, ...CLIENTS]) {
    cpSync(new URL("../" + path, import.meta.url), dir + "/" + path, { recursive: true });
  }
  process.chdir(dir);
  for (const language of CLIENTS) {
    update(language, null, "99.1.2");
    const pin = parsePins(readFileSync("pins.toml", "utf8")).clients[language];
    assert.ok(pin.sdk.endsWith(" 99.1.2"));
    const file = language === "php" ? "php/composer.json" : "ruby/Gemfile";
    assert.match(readFileSync(file, "utf8"), /"99\.1\.2"/);
    assert.match(readFileSync(language + "/Dockerfile", "utf8"), /update docusign/);
  }
  for (const [index, language] of LANGUAGES.entries()) {
    const commit = String(index).repeat(40);
    update(language, commit, "99.1.2", "98.7.6");
    const pin = parsePins(readFileSync("pins.toml", "utf8")).sources[language];
    assert.equal(pin.commit, commit);
    assert.ok(pin.sdk.endsWith(" 99.1.2"));
    assert.ok(readFileSync(language + "/Dockerfile", "utf8").includes("99.1.2"));
  }
  assert.ok(readFileSync("csharp/Driver/Driver.csproj", "utf8").includes("[99.1.2]"));
  const java = readFileSync("java/Dockerfile", "utf8");
  assert.ok(java.includes("<jersey.version>98.7.6<"));
  assert.ok(java.includes("docusign-rooms-java"));
});

test("all nine faults still apply to the current harness", async t => {
  const { cases, inject } = await import("../selftest.mjs");
  const { cpSync, mkdtempSync, rmSync } = await import("node:fs");
  assert.equal(cases.length, 9);
  for (const fault of cases) {
    const dir = mkdtempSync("fault-test-");
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    const file = fault[3];
    for (const path of [file, "lib/results.mjs", "lib/pins.mjs"]) cpSync(new URL("../" + path, import.meta.url), dir + "/" + path);
    await inject(dir, fault);
    assert.notEqual(readFileSync(dir + "/" + file, "utf8"), read("../" + file));
    if (file.endsWith(".sh")) {
      const { required } = await import(pathToFileURL(dir + "/lib/results.mjs"));
      assert.deepEqual(required(1), [{ part: "suite", level: null }]);
    }
  }
});

test("one invalid weekly report leaves the other failures visible", () => {
  const script = read("../../../.github/workflows/conformance-weekly.yml");
  const body = script.slice(script.indexOf("const COUNT"), script.indexOf("const gh ="));
  const lines = Function("existsSync", "readFileSync", body + "\nreturn lines")(() => true, file =>
    file.includes("node") ? "{" : file.includes("java") ? "[{}]" :
      JSON.stringify([{ language: "python", scenario: 1, result: "fail" }]));
  assert.ok(lines.includes("- python 1 fail"));
  for (const lang of ["node", "java", "csharp"]) assert.ok(lines.includes("- " + lang + " invalid report"));
});

test("approval requires both release image checks", () => {
  const release = read("../../../.github/workflows/release.yml");
  for (const arch of ["amd64", "arm64"]) {
    assert.ok(release.includes("image-artifact: image-" + arch));
    assert.ok(release.split("  approve:\n")[1].split("\n")[0].includes("conformance-" + arch));
  }
});

test("runner homes and caches live on the writable build volume", () => {
  const runner = read("../compose.yaml").split("x-runner:")[1].split("services:")[0];
  assert.ok(runner.includes("HOME: /build"));
  assert.ok(runner.includes("XDG_CACHE_HOME: /build/.cache"));
  assert.ok(runner.includes("DOTNET_CLI_HOME: /build"));
  assert.ok(read("../java/build.sh").includes("-Duser.home=/build"));
});

test("weekly Node checks have separate outcomes", async () => {
  const { weeklyCells } = await import("./weekly.mjs");
  const own = ["settings", "groups"].map(check => ({
    check, language: "node", result: "pass", runs: [{ result: "pass", log: "logs/" + check + ".txt" }],
  }));
  own[1].runs[0].result = "fail";
  assert.deepEqual(weeklyCells({ cells: [], own }).map(c => [c.scenario, c.result]),
    [["settings", "pass"], ["groups", "fail"]]);
});
