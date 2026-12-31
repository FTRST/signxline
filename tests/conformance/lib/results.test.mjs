// Synthetic reports let us vary one cell at a time.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { inspect } from "node:util";
import { folder } from "./fixture.mjs";
import { CLIENTS, LANGUAGES, parsePins } from "./pins.mjs";
import {
  SCENARIOS as labels, PUBLISHED, isSettled, notOffered,
  check, checkLogs, intoMatrix, keySecrets, kindOf, redact, required, SHORTEST_SECRET, toMatrix, verdicts, writeLog, writeReport,
} from "./results.mjs";

const script = fileURLToPath(new URL("results.mjs", import.meta.url));
const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
const matrixText = read("../../../docs/compat/matrix.md");

// The pins of this repository, with tests for the suites as Tasks 7 to 10 will
// name them.
const pins = parsePins(read("../pins.toml"));
for (const language of LANGUAGES) {
  pins.sources[language].tests = { 1: ["first", "view"], 2: ["mail"], 10: ["values"] };
}

function cell(scenario, language) {
  const runs = required(scenario).map(({ part, level }) => ({
    part,
    level,
    result: scenario === 33 ? "not_offered" : "pass",
    seconds: 3,
    validators: level ? ["pyhanko", "dss"].map(validator => ({ validator, verdict: "pass", level })) : [],
    tests: part === "suite" ? [...pins.sources[language].tests[scenario]] : [],
    log: `logs/${scenario}-${language}-${part}-${level}.txt`,
  }));
  return { scenario, language, result: runs[0].result, reason: "", runs };
}

// The folder of a report, with a log for each of its runs.
function withLogs(t, of) {
  const dir = folder(t);
  [...of.cells, ...of.own].flatMap((c) => c.runs).forEach((run) => writeLog(dir, run.log, "done\n", []));
  return dir;
}

const SCENARIOS = labels.map((_, i) => i + 1);
const total = SCENARIOS.length * LANGUAGES.length;

const ownCell = (language, check = "settings") => ({
  language, result: "pass", reason: "",
  runs: [{ part: "driver", level: null, result: "pass", seconds: 1, tests: [], log: `logs/${check}-${language}-driver.txt` }],
});

function report(languages = LANGUAGES, more = {}) {
  return {
    pins: structuredClone(pins),
    sources: languages.map((language) => {
      const { commit, added } = pins.sources[language];
      return { language, commit, added: [...added] };
    }),
    image: `sha256:${"a".repeat(64)}`,
    mode: "dev",
    kind: languages.length === 4 ? "full" : "partial",
    cells: languages.flatMap((language) => SCENARIOS.map((scenario) => cell(scenario, language))),
    own: [
      ...languages.map(language => ({ check: "settings", ...ownCell(language) })),
      ...(languages.includes("node") ? [{ check: "groups", ...ownCell("node", "groups") }] : []),
      ...(languages.length === 4 ? CLIENTS.map(language => ({ check: "smoke", ...ownCell(language, "smoke") })) : []),
    ],
    ...more,
  };
}

const find = (of, scenario, language) => of.cells.find((c) => c.scenario === scenario && c.language === language);
const verdict = (of, scenario, language = "node") => find({ cells: verdicts(of, pins) }, scenario, language);

test("each cell needs the runs of the spec's section 4", () => {
  const text = (scenario) => required(scenario).map(({ part, level }) => `${part} ${level}`);
  for (const scenario of [1, 2, 10]) {
    assert.deepEqual(text(scenario), ["suite null", "driver B-T", "driver B-B"]);
  }
  assert.deepEqual(text(11), ["driver B-T", "driver B-B"]);
  for (const scenario of [3, 4, 5, 6, 7, 8, 9, 12, 13, ...SCENARIOS.slice(13)]) {
    assert.deepEqual(text(scenario), ["driver null"]);
  }
  assert.throws(() => required(labels.length + 1));
});

test("a full run in which every cell is settled covers the whole table", () => {
  const all = verdicts(report(), pins);
  assert.equal(all.length, total);
  assert.deepEqual(all.filter(c => !isSettled(c)), []);
});

test("a cell passes only if every required run is there once and passed", () => {
  const changes = {
    "without its suite": (c) => c.runs.shift(),
    "with B-T alone": (c) => c.runs.pop(),
    "B-B twice, no B-T": (c) => (c.runs[1].level = "B-B"),
    "a run twice": (c) => c.runs.push(structuredClone(c.runs[2])),
    "a run too many": (c) => c.runs.push({ ...c.runs[2], level: null }),
    "a run that failed": (c) => (c.runs[2].result = "fail"),
    "a run that was skipped": (c) => (c.runs[2].result = "skipped"),
    "a run without a result": (c) => delete c.runs[1].result,
    "a run without a log": (c) => delete c.runs[1].log,
    "a log outside the report": (c) => (c.runs[1].log = "logs/../../x.txt"),
    "a run without a time": (c) => delete c.runs[1].seconds,
  };
  for (const [what, change] of Object.entries(changes)) {
    const made = report();
    change(find(made, 1, "node"));
    assert.equal(verdict(made, 1).result, "fail", what);
    assert.equal(verdict(made, 1, "java").result, "pass", what);
  }
  const twice = report();
  find(twice, 1, "node").runs.push(find(twice, 1, "node").runs[2]);
  assert.equal(verdict(twice, 1).reason, "driver B-B is there twice");
  const cellTwice = report();
  cellTwice.cells.push(find(cellTwice, 3, "node"));
  assert.deepEqual(verdict(cellTwice, 3), { scenario: 3, language: "node", result: "fail", reason: "it is in the report twice" });
});

test("a stored result is not believed, and can only take a pass away", () => {
  const made = report();
  find(made, 3, "node").runs[0].result = "fail";
  assert.equal(verdict(made, 3).result, "fail");
  find(made, 11, "node").result = "fail";
  assert.equal(verdict(made, 11).result, "fail");
  find(made, 13, "node").result = "not_run";
  assert.equal(verdict(made, 13).result, "not_run");
  find(made, 5, "node").runs = [];
  assert.equal(verdict(made, 5).result, "not_run");
  find(made, 6, "node").runs[0].result = "not_run";
  assert.equal(verdict(made, 6).result, "not_run");
  // Some of the runs that a cell needs are no pass, and no "not run" either.
  find(made, 2, "node").runs.length = 1;
  assert.equal(verdict(made, 2).result, "fail");
});

test("a suite result without exactly the pinned tests is a failure", () => {
  for (const tests of [
    [], ["first"], ["first", "view", "more"], ["first", "first"], ["first", "view", "view"], ["First", "view"],
    ["first", { name: "view", result: "skipped" }], undefined, "first view",
  ]) {
    const made = report();
    find(made, 1, "node").runs[0].tests = tests;
    assert.equal(verdict(made, 1).result, "fail", JSON.stringify(tests));
    assert.match(verdict(made, 1).reason, /pinned tests/);
  }
  const reordered = report();
  find(reordered, 1, "node").runs[0].tests.reverse();
  assert.equal(verdict(reordered, 1).result, "pass");
  // Without names in the pins nothing can pass, whatever ran.
  const unpinned = parsePins(read("../pins.toml"));
  const empty = report();
  find(empty, 2, "node").runs[0].tests = [];
  for (const made of [report(), empty]) {
    assert.equal(verdicts(made, unpinned).find((c) => c.scenario === 2 && c.language === "node").result, "fail");
  }
});

test("a cell whose source scenario didn't pass is not run", () => {
  for (const [source, users] of [[1, [4, 5]], [2, [6, 7, 8]], [10, [9, 12]]]) {
    for (const change of [(c) => (c.runs[0].result = "fail"), (c) => (c.runs = [])]) {
      const made = report();
      change(find(made, source, "node"));
      for (const scenario of users) {
        const { result, reason } = verdict(made, scenario);
        assert.deepEqual([result, reason], ["not_run", `scenario ${source} didn't pass`]);
        assert.equal(verdict(made, scenario, "python").result, "pass");
      }
      assert.equal(verdict(made, 3).result, "pass");
    }
  }
  const alone = report(["node"]);
  alone.cells = [find(alone, 5, "node")];
  assert.equal(verdicts(alone, pins)[0].result, "not_run");
  // Stand-ins take the place of the source scenarios. Such a report goes nowhere.
  alone.kind = "stand_in";
  assert.equal(verdicts(alone, pins)[0].result, "pass");
});

test("the examples of a language must be the pinned ones", () => {
  const changes = [
    (s) => (s.commit = "0".repeat(40)),
    (s) => s.added.push("Example.js"),
    (s) => (s.language = "other"),
  ];
  for (const change of changes) {
    const made = report();
    change(made.sources[0]);
    assert.equal(verdict(made, 3).result, "fail");
    assert.equal(verdict(made, 3, "java").result, "pass");
  }
  const twice = report();
  twice.sources.push({ ...twice.sources[0], commit: "0".repeat(40) });
  assert.equal(verdict(twice, 3).result, "fail");
});

test("the matrix has the verdicts, and the same report gives the same bytes", () => {
  const made = report();
  find(made, 2, "java").runs.pop();
  find(made, 9, "csharp").runs = [];
  find(made, 9, "csharp").reason = `failed in /home/somebody at ${new Date().toISOString()}`;
  const table = toMatrix(made, pins);
  assert.match(table, /^\| 1 \| Embedded signing \| pass \| pass \| pass \| pass \|$/m);
  assert.match(table, /^\| 2 \| Signing via email \| pass \| pass \| fail \| pass \|$/m);
  assert.match(table, /^\| 6 \| Envelope recipients \| pass \| pass \| not run \| pass \|$/m);
  assert.match(table, /^\| 9 \| Envelope tab data \| pass \| pass \| pass \| not run \|$/m);
  assert.match(table, /^- 2, Java: fail: driver B-B is missing$/m);
  assert.match(table, /^- 6, Java: not run: scenario 2 didn't pass$/m);
  assert.doesNotMatch(table, /somebody|\/home|\d\d:\d\d/);
  assert.ok(table.includes(pins.sources.node.commit) && table.includes(made.image));

  const shuffled = structuredClone(made);
  shuffled.cells.reverse();
  shuffled.sources.reverse();
  shuffled.cells.forEach((c) => c.runs.reverse().forEach((run) => (run.seconds += 5)));
  assert.equal(toMatrix(shuffled, pins), table);
  // Podman gives an image's ID without the name of the hash.
  assert.equal(toMatrix({ ...made, image: "a".repeat(64) }, pins), table);
});

test("only a full run of the pins reaches the matrix", () => {
  const refused = {
    partial: { kind: "partial" },
    weekly: { kind: "weekly" },
    "stand-in": { kind: "stand_in" },
    "no kind": { kind: undefined },
    "production mode": { mode: "prod" },
    "no image": { image: "signxline:latest" },
  };
  for (const [what, more] of Object.entries(refused)) {
    assert.throws(() => toMatrix(report(LANGUAGES, more), pins), /not a full run/, what);
  }
  assert.throws(() => toMatrix(report(["node"], { kind: "full" }), pins), /not a full run/);
  const changes = {
    "a cell less": (r) => r.cells.pop(),
    "a cell twice": (r) => r.cells.push(r.cells[0]),
    "a cell for another": (r) => (r.cells[0] = r.cells[1]),
    "a cell too many": (r) => r.cells.push({ ...r.cells[0], scenario: labels.length + 1 }),
    "missing groups": r => r.own = r.own.filter(c => c.check !== "groups"),
    "missing smoke": (r) => r.own.pop(),
    "older pins": (r) => (r.pins.sources.java.sdk = "docusign-esign-java 6.3.0"),
    "other tests in its pins": (r) => (r.pins.sources.node.tests[2] = []),
    "a source less": (r) => r.sources.pop(),
    "another commit": (r) => (r.sources[1].commit = "0".repeat(40)),
  };
  for (const [what, change] of Object.entries(changes)) {
    const made = report();
    change(made);
    assert.throws(() => toMatrix(made, pins), /not a full run/, what);
  }
});

test("a result from a named image, or of a part, isn't a full run", () => {
  const all = { languages: [...LANGUAGES, ...CLIENTS] };
  assert.equal(kindOf({ languages: LANGUAGES }), "partial");
  assert.equal(kindOf(all), "full");
  assert.equal(kindOf({ ...all, named: true }), "partial");
  assert.equal(kindOf({ ...all, scenario: 3 }), "partial");
  assert.equal(kindOf({ languages: ["node"] }), "partial");
  assert.equal(kindOf({ ...all, standIn: true, named: true }), "stand_in");
  assert.equal(kindOf({ ...all, weekly: true }), "weekly");
});

test("a release needs exactly all cells, all settled", (t) => {
  const matrix = intoMatrix(matrixText, toMatrix(report(), pins));
  const folderOfLogs = withLogs(t, report());
  const release = (made, more = {}) => check(made, { release: true, matrix, pins, folder: folderOfLogs, ...more });
  assert.deepEqual(release(report()), { problems: [], compared: total });
  const changes = {
    "a cell less": (r) => r.cells.pop(),
    "a cell twice": (r) => r.cells.push(r.cells[0]),
    "a cell too many": (r) => r.cells.push({ ...r.cells[0], scenario: labels.length + 1 }),
    "a cell not run": (r) => (find(r, 3, "node").runs = []),
    "a cell failed": (r) => (find(r, 3, "node").runs[0].result = "fail"),
    partial: (r) => (r.kind = "partial"),
    "a stand-in": (r) => (r.kind = "stand_in"),
  };
  for (const [what, change] of Object.entries(changes)) {
    const made = report();
    change(made);
    assert.notDeepEqual(release(made).problems, [], what);
  }
  // A table that says "fail" too doesn't make a release of it.
  const failed = report();
  find(failed, 3, "node").runs[0].result = "fail";
  const agreeing = intoMatrix(matrixText, toMatrix(failed, pins));
  assert.deepEqual(release(failed, { matrix: agreeing }).problems, ["3, node: fail: driver didn't pass"]);
  // Nor does one without its logs.
  assert.match(release(report(), { folder: undefined }).problems.join(), /logs/);
  assert.match(release(report(), { folder: folder(t) }).problems.join(), /no such log/);
  // The table names the image and the commits that were tested.
  const other = release({ ...report(), image: `sha256:${"b".repeat(64)}` });
  assert.deepEqual(other.problems, ["the matrix names another image or other commits than this report"]);
  for (const changed of [matrix.replace(pins.sources.java.commit, "0".repeat(40)), matrix.replace("aaaa", "bbbb")]) {
    assert.notEqual(changed, matrix);
    assert.deepEqual(release(report(), { matrix: changed }).problems, other.problems);
  }
  // The table must hold the results too.
  assert.notDeepEqual(release(report(), { matrix: matrixText }).problems, []);
});

test("a Node-only report finds a wrong Node cell, and ignores the other languages", () => {
  const full = report();
  find(full, 3, "python").runs = [];
  const matrix = intoMatrix(matrixText, toMatrix(full, pins));
  const node = (made) => check(made, { languages: ["node"], matrix, pins });
  assert.deepEqual(node(report(["node"])), { problems: [], compared: labels.length });

  const failed = report(["node"]);
  find(failed, 3, "node").runs = [];
  assert.deepEqual(node(failed).problems, ["3, node: the matrix says pass, this run says not run"]);
  // The other way round, too: the table is then out of date.
  const wrong = matrix.replace(/^(\| 3 \| [^|]+\|) pass \|/m, "$1 fail |");
  assert.deepEqual(check(report(["node"]), { languages: ["node"], matrix: wrong, pins }).problems, [
    "3, node: the matrix says fail, this run says pass",
  ]);
  assert.deepEqual(check(report(["java"]), { languages: ["java"], matrix: wrong, pins }).problems, []);

  const short = report(["node"]);
  short.cells.pop();
  assert.ok(node(short).problems.join().includes(labels.length + ", node: not in the report"));
  assert.notDeepEqual(node(report(["java"])).problems, []);
  assert.notDeepEqual(node(report(["node"], { kind: "stand_in" })).problems, []);
  assert.notDeepEqual(node(report(["node"], { kind: "weekly" })).problems, []);
  assert.notDeepEqual(node(report(["node"], { mode: "prod" })).problems, []);
  assert.throws(() => check(report(["node"]), { matrix, pins }), /release or languages/);
  assert.throws(() => check(report(["node"]), { languages: ["unknown"], matrix, pins }), /no such language/);
});

test("CI compares the Node cells already published", () => {
  assert.deepEqual(check(report(["node"]), { languages: ["node"], matrix: matrixText, pins }), {
    // The report here passes every published cell, but two examples of Node's are faulty.
    problems: [16, 26].map(n => `${n}, node: the matrix says faulty example, this run says pass`),
    compared: PUBLISHED,
  });
});

test("a matrix without its one block, or with a broken one, is a problem", () => {
  const table = toMatrix(report(), pins);
  const full = intoMatrix(matrixText, table);
  assert.equal(intoMatrix(full, table), full);
  for (const text of ["# Matrix\n", `${full}\n${full}`]) {
    assert.throws(() => intoMatrix(text, table), /marked block/);
    assert.throws(() => check(report(["node"]), { languages: ["node"], matrix: text, pins }), /marked block/);
  }
  for (const broken of [full.replace(/^\| 3 \|.*\n/m, ""), full.replace("| pass |", "| yes |")]) {
    assert.throws(() => check(report(["node"]), { languages: ["node"], matrix: broken, pins }), /can't be read/);
  }
});

const b64 = (value) => Buffer.from(JSON.stringify(value)).toString("base64url");
const jwt = `${b64({ alg: "RS256", typ: "JWT" })}.${b64({ sub: "user", aud: "account-d" })}.${"Sg9_-x".repeat(20)}`;
const opaque = "q7Vd-Tz0_kPmW2nXbY4cHsJfR9uLaE1oGiN5tQ3xZ8w";
const wrapped = (value, size = 24) => value.match(new RegExp(`.{1,${size}}`, "g")).join("\n    ");
const percent = (value) => encodeURIComponent(value).replaceAll(".", "%2E");

test("links, tokens and codes are removed", () => {
  const texts = {
    "signing link": `Open https://sign.example.test/s/${opaque} to sign`,
    "embedded view": `{"url":"https://sign.example.test/signing/view/${opaque}"}`,
    "download link": `GET https://sign.example.test/signing/d/${opaque}`,
    "escaped link": `{"url":"https:\\/\\/sign.example.test\\/s\\/${opaque}"}`,
    "encoded link": `returnUrl=${percent(`https://sign.example.test/signing/view/${opaque}`)}&x=1`,
    "twice encoded": `u=https%253A%252F%252Fsign.example.test%252Fs%252F${opaque}`,
    "split link": `https://sign.example.test/signing/d/${wrapped(opaque)}\nnext line`,
    bearer: `Authorization: Bearer ${opaque}`,
    "bearer, encoded": `authorization=Bearer%20${opaque}`,
    "bearer, plus": `header=Bearer+${opaque}`,
    "bearer, on the next line": `Authorization: Bearer\n    ${opaque}`,
    "bearer, split": `Authorization: Bearer ${wrapped(opaque)}`,
    "basic": `Authorization: Basic ${Buffer.from(`key:${opaque}`).toString("base64")}`,
    jwt: `token ${jwt} expired`,
    "jwt, encoded": `grant_type=jwt&assertion=${percent(jwt)}`,
    "jwt, split": `The assertion is ${wrapped(jwt, 64)}\n`,
    "jwt, split with \\n in JSON": `{"error":"bad ${jwt.match(/.{1,40}/g).join("\\n")}"}`,
    "access token": `{"access_token":"${opaque}","token_type":"Bearer"}`,
    "access token, split": `{"access_token": "${wrapped(opaque)}"}`,
    "refresh token": `refresh_token=${opaque}&client_id=1`,
    "a token by name": `{"token":"${opaque}"}`,
    "split, then more text": `GET /signing/view/${wrapped(opaque, 20)} was refused`,
    "bearer, split, then more text": `Authorization: Bearer ${wrapped(opaque, 20)} expired`,
    "jwt, split, then more text": `token ${wrapped(jwt, 64)} expired`,
    "link, split after the slash": `https://sign.example.test/s/\n${opaque}`,
    // What the signing app sends.
    "access code, signing app": `POST /signing/api/sessions/1/access-code {"code":"4711abc"}`,
    "access code, signing app, spaces": `{"code": "my 4711abc"}`,
    "access code": `{"accessCode":"4711abc"}`,
    "access code with spaces": `{"accessCode": "open 4711abc now"}`,
    "access code, escaped": `body: "{\\"accessCode\\":\\"4711abc\\"}"`,
    "access code, encoded": `q=${percent('{"accessCode":"4711abc"}')}`,
    "access code, query": `POST /x?access_code=4711abc&y=2`,
    "access code, Python": `{'access_code': '4711abc', 'name': 'x'}`,
    "access code, C#": `AccessCode = 4711abc, Name = x`,
    "access code, prose": `The access code: 4711abc`,
    "authorization code": `Location: http://localhost:5000/callback?code=${opaque}&state=1`,
    "authorization code, short": `GET /cb?state=1&code=4711abc`,
    "authorization code, letters only": `GET /cb?code=4711abc&code=vQzKpWmXj`,
    "authorization code, form": `grant_type=authorization_code&code=${opaque}`,
    "authorization code, on its own": `body: code=${opaque}`,
    "authorization code, JSON": `{"code":"${opaque}"}`,
    "authorization code, encoded": `u=%2Fcb%3Fcode%3D${opaque}%26state%3D1`,
    "verifier": `code_verifier=${opaque}`,
    "secret": `client_secret=4711abc`,
    cookie: `Set-Cookie: signing_session=4711abc; HttpOnly`,
  };
  for (const [what, text] of Object.entries(texts)) {
    const result = redact(text);
    assert.match(result, /\[removed\]/, what);
    // No piece of a secret, also not of one that was split.
    for (const secret of [opaque, jwt, Buffer.from(`key:${opaque}`).toString("base64"), "4711abc", "vQzKpWmXj"]) {
      for (let at = 0; at + 7 <= secret.length; at++) {
        assert.ok(!result.includes(secret.slice(at, at + 7)), `${what}: ${result}`);
      }
    }
    assert.equal(redact(result), result, what);
  }
  assert.equal(redact(`a /s/${opaque} b`), "a /s/[removed] b");
  assert.match(redact(`https://x.test/signing/d/${wrapped(opaque)}\nnext line`), /\nnext line$/);
});

test("ordinary text stays as it is", () => {
  for (const text of [
    "",
    "✔ sendEnvelopeForEmbeddedSigning method should create an envelope and a recipients view (3 s)",
    "test_sign_via_email PASSED\ntest_embedded_signing_worker PASSED\n",
    "Bearer token is missing. Bearer authentication is required.",
    '{"token_type":"Bearer","expires_in":3600}',
    '{"errorCode":"ENVELOPE_DOES_NOT_EXIST","message":"The access code is wrong."}',
    "{ code: 'ECONNREFUSED' }",
    '{"code":"ERR_MODULE_NOT_FOUND"}',
    '{"code":"ECONNREFUSED","statusCode":"401"}',
    '{"code":401}',
    "exit code=1\nstatus code: 401",
    "error code: 0x80131500",
    "Unhandled exception, error code: 0x80131500.",
    "The test host ended with exit code: 1234\nexit code: -1073741819",
    `commit ${"079c5eb22f931932bc4480d14843071d3a3f2d01"} image sha256:${"b".repeat(64)}`,
    "envelopeId: 6f9619ff-8b86-d011-b42d-00c04fc964ff",
    "/restapi/v2.1/accounts/6f9619ff/envelopes/1/documents/combined",
    "GET /s/{token} 200\nGET /signing/api/sessions 200",
    "Authorization: Bearer [removed]\n200 OK",
    `GET /signing/view/[removed]\nversion2 of the page`.replace("[removed]", "{token}"),
    "files in /s/\nnext line",
    "Authorization: Bearer [removed]\n2026-12-24T10:00:00Z INFO done",
    "at PrivateKeyJwtKeyJsonHandlerFactory (node:internal/modules:1)",
    "grant_type=authorization_code&redirect_uri=x",
  ]) {
    assert.equal(redact(text), text, text);
  }
});

test("logs and reports are redacted before they are written", (t) => {
  const dir = folder(t);
  writeLog(dir, "logs/1-node-driver-B-T.txt", Buffer.from(`Authorization: Bearer ${opaque}\ndone\n`), []);
  assert.equal(readFileSync(join(dir, "logs/1-node-driver-B-T.txt"), "utf8"), "Authorization: Bearer [removed]\ndone\n");
  assert.throws(() => writeLog(dir, "../x.txt", "x", []));
  assert.throws(() => writeLog(dir, "/tmp/x.txt", "x", []));

  const made = report(["node"]);
  find(made, 3, "node").reason = `error: no https://sign.example.test/s/${opaque} for "${jwt}"`;
  writeReport(dir, made, []);
  const written = readFileSync(join(dir, "report.json"), "utf8");
  assert.ok(!written.includes(opaque) && !written.includes(jwt.slice(-30)));
  const back = JSON.parse(written);
  assert.deepEqual([back.image, back.sources, back.pins], [made.image, made.sources, made.pins]);
});

test("each run has a log beside the report, and it is redacted", (t) => {
  const dir = folder(t);
  const made = report(["node"]);
  const logs = [...made.cells, ...made.own].flatMap((c) => c.runs.map((run) => run.log));
  logs.forEach((log) => writeLog(dir, log, "done\n", []));
  assert.deepEqual(checkLogs(made, dir), []);
  writeFileSync(join(dir, logs[0]), `Bearer ${opaque}\n`);
  assert.match(checkLogs(made, dir).join(), /is not redacted/);
  writeFileSync(join(dir, logs[0]), "done\n");
  delete made.cells[0].runs[0].log;
  made.cells[1].runs[0].log = "logs/none.txt";
  assert.equal(checkLogs(made, dir).length, 2);
});

test("make conformance-matrix writes the table from a full run only", async (t) => {
  const dir = folder(t);
  const target = join(dir, "matrix.md");
  writeFileSync(target, matrixText);
  // The suites of this report ran other tests than pins.toml names, so they fail.
  const made = report(LANGUAGES, { pins: parsePins(read("../pins.toml")) });
  const write = (of) => {
    writeReport(dir, of, []);
    return execFileSync(process.execPath, [script, "matrix", join(dir, "report.json"), target], {
      encoding: "utf8",
      stdio: "pipe",
    });
  };
  assert.throws(() => write(made), /has no log|no such log|ENOENT/);
  mkdirSync(join(dir, "logs"));
  [...made.cells, ...made.own].flatMap((c) => c.runs).forEach((run) => writeLog(dir, run.log, "done\n", []));
  assert.throws(() => write({ ...made, kind: "partial" }), /not a full run/);
  assert.equal(readFileSync(target, "utf8"), matrixText);
  assert.throws(() => write({ ...made, content: "0".repeat(64) }), /checkout/);
  const { readCheckout } = await import("./checkout.mjs");
  made.content = (await readCheckout(fileURLToPath(new URL("../../..", import.meta.url)), true)).content;
  write(made);
  assert.match(readFileSync(target, "utf8"), /^\| 3 \| Send binary documents \| pass \| pass \| pass \| pass \|$/m);
  assert.match(readFileSync(target, "utf8"), /^\| 1 \| Embedded signing \| fail \| fail \| fail \| fail \|$/m);
});

// 43 characters, as a link's token of 256 bits has.
const token = opaque.slice(0, 43);

const gone = (result, secret, what) => {
  for (let at = 0; at + 7 <= secret.length; at++) {
    assert.ok(!result.includes(secret.slice(at, at + 7)), `${what}: ${result}`);
  }
};

test("secrets under names without quotes are removed", () => {
  const long = { "Node, query": { query: { code: token } }, "Node, token": { token }, "Node, deep": { a: { token } } };
  const texts = {
    ...Object.fromEntries(Object.entries(long).map(([what, value]) => [what, [inspect(value), token]])),
    "Node, code": [inspect({ code: "4711abc" }), "4711abc"],
    "code:": [`code: ${token}`, token],
    "code =": ["code = 4711abc", "4711abc"],
    "authorization_code": [`authorization_code: ${token}`, token],
    authorizationCode: ["authorizationCode=4711abc", "4711abc"],
    "token=": [`token=${token}`, token],
    "?token=": [`GET /x?token=${token}&a=1`, token],
    "access token:": [`access token: ${token}`, token],
    "bearer:": [`bearer: ${token}`, token],
    "access code": ["access code 4711abc", "4711abc"],
    "access code is": ["The access code is 4711abc.", "4711abc"],
    "--access-code": ["run --access-code 4711 --x", "4711"],
  };
  for (const [what, [text, secret]] of Object.entries(texts)) {
    const result = redact(text);
    assert.match(result, /\[removed\]/, `${what}: ${result}`);
    gone(result, secret, what);
    assert.ok(!result.includes(secret), what);
    assert.equal(redact(result), result, what);
  }
});

test("more ways of writing a link or a token", () => {
  const half = [token.slice(0, 20), token.slice(20)];
  const texts = {
    "\\u002F": `{"url":"https:\\u002F\\u002Fx.test\\u002Fs\\u002F${token}"}`,
    "bearer, twice encoded": `h=Bearer%2520${token}`,
    "a backslash at the line's end": `Bearer ${half[0]}\\\n${half[1]} refused`,
    "a link, backslash": `GET /signing/view/${half[0]}\\\n  ${half[1]} 200`,
    "concatenation": `url = "https://x.test/s/${half[0]}" +\n    "${half[1]}";`,
    "concatenation, Node": `token: '${half[0]}' +\n    '${half[1]}'`,
    "concatenation after the slash": `"https://x.test/s/" + "${token}"`,
  };
  for (const [what, text] of Object.entries(texts)) {
    const result = redact(text);
    assert.match(result, /\[removed\]/, what);
    gone(result, token, what);
    assert.ok(!result.includes(half[1]), `${what}: ${result}`);
  }
});

test("the line after a whole link stays, and a short path is no link", () => {
  assert.equal(redact(`GET /s/${token}\ntest_sign_1 PASSED`), "GET /s/[removed]\ntest_sign_1 PASSED");
  assert.equal(redact(`GET /signing/d/${token}\nTest9Passed ok`), "GET /signing/d/[removed]\nTest9Passed ok");
  for (const text of [
    "at load (/build/src/s/index.js:4:2)",
    "Unexpected token: identifier",
    "token_type: Bearer",
    "{ code: 'ECONNREFUSED', errno: -111 }",
    "code: 'ERR_HTTP2_STREAM_ERROR'",
    "{ statusCode: 401, code: 401 }",
    "The access code is wrong. Enter the access code again.",
  ]) {
    assert.equal(redact(text), text, text);
  }
});

// A value that no pattern knows as a secret, with what URLs and JSON change.
const known = "Zz9 pass/word+={x}é";
const plain = "hunter2-hunter2";
const all = (text) => [...text].map((c) => `\\u${c.charCodeAt(0).toString(16).padStart(4, "0")}`).join("");

// As in a mail: `=` and what isn't ASCII by their bytes, and `=` where a line is broken.
const quotedPrintable = (text, size, end) =>
  text
    .match(new RegExp(`.{1,${size}}`, "g"))
    .map((line) => line.replace(/[=é]/g, (c) => [...Buffer.from(c)].map((b) => `=${b.toString(16).toUpperCase()}`).join("")))
    .join(`=${end}`);

test("the run's own secrets are removed, however they are written", () => {
  for (const secret of [known, plain, token, "a_b-c.d/e+f="]) {
    const once = encodeURIComponent(secret);
    const b64s = ["base64", "base64url"].map((kind) => Buffer.from(secret).toString(kind));
    const forms = {
      "as it is": secret,
      encoded: once,
      "encoded twice": encodeURIComponent(once),
      "a form": once.replaceAll("%20", "+"),
      base64: b64s[0],
      base64url: b64s[1],
      "within base64": Buffer.from(`user:${secret}`).toString("base64"),
      "within base64, one more": Buffer.from(`users:${secret}`).toString("base64"),
      json: JSON.stringify(secret).slice(1, -1),
      "json slashes": secret.replaceAll("/", "\\/"),
      "json \\u002F": secret.replaceAll("/", "\\u002F"),
      "all \\u": all(secret),
      split: wrapped(secret, 5),
      "split, \\n": secret.match(/.{1,5}/g).join("\\n"),
      "split, backslash": secret.match(/.{1,5}/g).join("\\\n"),
      "split, concatenated": `"${secret.match(/.{1,5}/g).join('" +\n "')}"`,
      "json slashes, encoded": encodeURIComponent(secret.replaceAll("/", "\\/")),
      "all \\u, encoded": encodeURIComponent(all(secret)),
      "all \\x": [...Buffer.from(secret, "latin1")].map((byte) => `\\x${byte.toString(16).padStart(2, "0")}`).join(""),
      "quoted-printable": quotedPrintable(secret, 5, "\r\n"),
      "quoted-printable, \\n": quotedPrintable(secret, 9, "\n"),
      "quoted-printable in JSON": quotedPrintable(secret, 5, "\\r\\n"),
      html: secret.replaceAll("/", "&#x2F;").replaceAll("+", "&#43;").replaceAll("=", "&#61;"),
      "html names": secret.replaceAll("/", "&sol;").replaceAll("+", "&plus;").replaceAll("=", "&equals;")
        .replaceAll("_", "&lowbar;").replaceAll("-", "&hyphen;"),
      "html names, others": secret.replaceAll("-", "&dash;").replaceAll(".", "&period;"),
      "all html": [...secret].map((c) => `&#${c.codePointAt(0)};`).join(""),
    };
    for (const [what, form] of Object.entries(forms)) {
      const result = redact(`x <<${form}>> y`, [secret]);
      assert.match(result, /^x <<"?.{0,8}\[removed\].{0,8}"?>> y$/s, `${what}: ${result}`);
      assert.equal(redact(result, [secret]), result, what);
    }
  }
  assert.equal(redact(`a ${plain} b ${plain}`, [plain]), "a [removed] b [removed]");
  assert.equal(redact("nothing here", [plain, known]), "nothing here");
  const key = "-----BEGIN KEY-----\nAbCd1234EfGh\nIjKl5678MnOp\n-----END KEY-----\n";
  assert.equal(redact(`{"key":${JSON.stringify(key)}}`, [key]), '{"key":"[removed]\\n"}');
});

test("a key is removed whole and line by line", () => {
  const lines = ["AbCd1234EfGh/+IjKl", "MnOp5678QrSt/+UvWx", "Yz0="];
  const key = `-----BEGIN KEY-----\n${lines.join("\n")}\n-----END KEY-----\n`;
  const secrets = keySecrets(key);
  // The last line is too short to be told from text.
  assert.deepEqual(secrets, [key, lines[0], lines[1]]);
  assert.equal(redact(key, secrets), "[removed]\n");
  assert.equal(redact(`a ${lines[1]} b`, secrets), "a [removed] b");
  assert.equal(redact("-----BEGIN KEY-----", secrets), "-----BEGIN KEY-----");
  // A line that ends in `=`, before a line break.
  assert.equal(redact("x AbCd1234EfGh==\ny", ["AbCd1234EfGh=="]), "x [removed]\ny");
});

test("a secret too short to be told from text is refused", () => {
  assert.equal(SHORTEST_SECRET, 6);
  for (const secret of ["", "4711a", "  a  b ", 471100, null]) {
    assert.throws(() => redact("x", [secret]), /secret/, String(secret));
  }
  assert.equal(redact("x 4711ab", ["4711ab"]), "x [removed]");
});

test("nothing is written without the list of the run's secrets", (t) => {
  const dir = folder(t);
  assert.throws(() => writeLog(dir, "logs/a.txt", "x"), /secrets/);
  assert.throws(() => writeReport(dir, report(["node"])), /secrets/);
  assert.ok(!existsSync(join(dir, "logs/a.txt")) && !existsSync(join(dir, "report.json")));
  writeLog(dir, "logs/a.txt", `x ${plain} y`, [plain]);
  assert.equal(readFileSync(join(dir, "logs/a.txt"), "utf8"), "x [removed] y");
  const made = report(["node"]);
  find(made, 3, "node").reason = `no ${plain}`;
  writeReport(dir, made, [plain]);
  assert.ok(!readFileSync(join(dir, "report.json"), "utf8").includes(plain));
});

test("a text that was redacted stays as it is", () => {
  for (const text of [
    "Authorization: Bearer +access code token",
    "code=Authorization: Bearer +code: \n\n' + '\"bearer ",
    `"Authorization: Bearer +/s/\\n`,
  ]) {
    const once = redact(text);
    assert.match(once, /\[removed\]/);
    assert.equal(redact(once), once, text);
  }
  // Texts from the pieces that the patterns look for.
  const pieces = [
    "code", "code=", "code: ", "token=", "token: ", "bearer ", "Bearer ", "Authorization: Bearer ", "/s/", "%2Fs%2F",
    "Cookie: ", "access code is ", "access_code=", "'", '"', "\\", '\\"', "%22", "\n", "\\n", " ", "+", "' + '", "abc1",
    "4711abc", jwt, "a".repeat(28), "&", ".", "=", "{", "[removed]", "?code=", plain,
  ];
  let seed = 1;
  const next = (below) => (seed = (seed * 48271) % 2147483647) % below;
  for (let i = 0; i < 20_000; i++) {
    const text = Array.from({ length: 1 + next(9) }, () => pieces[next(pieces.length)]).join("");
    const once = redact(text, [plain]);
    // `checkLogs` doesn't know the secrets.
    assert.equal(redact(once), once, JSON.stringify(text));
  }
});

test("redacting always ends", () => {
  // In a process of its own, as nothing else could stop it.
  const attempt = (text, secret) =>
    execFileSync(process.execPath, ["--input-type=module", "-e", `
      import { redact } from ${JSON.stringify(new URL("results.mjs", import.meta.url).href)};
      try { process.stdout.write(redact(${JSON.stringify(text)}, [${JSON.stringify(secret)}])); }
      catch (error) { process.stdout.write("refused: " + error.message); }`], { encoding: "utf8", timeout: 5000 });
  for (const secret of ["removed", "[removed]", "emoved]", "ed][remo", "ed] [remo"]) {
    assert.match(attempt("x removed y [removed][removed]", secret), /^refused: .*replacement/, secret);
  }
  // Each round shows the secret once more. After too many, nothing is left.
  assert.equal(attempt(`${"c".repeat(5000)}[removed]`, "c[remov"), "[removed]");
});

test("a report with many texts and secrets is written at once", (t) => {
  const made = report();
  made.cells.forEach((c) => (c.reason = "nothing to see"));
  const secrets = Array.from({ length: 2000 }, (_, i) => `${plain}-${i}`);
  const before = Date.now();
  writeReport(folder(t), made, secrets);
  // Only stops what would never end. No test depends on how fast a machine is.
  assert.ok(Date.now() - before < 120_000, `${Date.now() - before} ms`);
});

test("no text makes redact slow", () => {
  const texts = [
    "access_code=abc1\n" + "%20".repeat(17) + "|",
    "access_code=abc1\n" + "%20".repeat(30_000) + "|",
    "\\".repeat(80_000),
    '"code' + "\\".repeat(80_000),
    "token:" + " ".repeat(80_000),
    "Bearer" + " +".repeat(40_000),
    "/s/".repeat(30_000),
    "code:".repeat(30_000),
    "eyJ.".repeat(30_000),
    "Bearer abcd1234" + "\nabcd1234".repeat(10_000) + "|",
    "' + ".repeat(30_000),
    "a1\\n".repeat(30_000),
    "&#".repeat(40_000),
    "=\\".repeat(40_000),
  ];
  for (const text of texts) {
    const before = Date.now();
    redact(text, [plain, token]);
    assert.ok(Date.now() - before < 120_000, `${Date.now() - before} ms: ${text.slice(0, 30)}`);
  }
});

test("a source without its list of added files is not the pinned one", () => {
  for (const added of [undefined, null, "evil.js", "", 3, {}, [3], ["evil.js"]]) {
    const made = report();
    made.sources[0].added = added;
    assert.equal(verdict(made, 3).result, "fail", JSON.stringify(added));
    assert.throws(() => toMatrix(made, pins), /not a full run/, JSON.stringify(added));
  }
});

test("a log serves one run only", (t) => {
  const made = report();
  find(made, 3, "node").runs[0].log = find(made, 11, "node").runs[0].log;
  for (const scenario of [3, 11]) {
    assert.deepEqual(verdict(made, scenario).reason.endsWith("shares its log with another run"), true);
  }
  const dir = withLogs(t, report());
  assert.match(checkLogs(made, dir).join(), /used twice/);
  const { log } = made.cells[0].runs[0];
  assert.throws(() => writeLog(dir, log, "again", []), /used twice/);
  assert.equal(readFileSync(join(dir, log), "utf8"), "done\n");
});

test("a cell that is none is a named problem", (t) => {
  for (const junk of [null, 3, "cell", { scenario: 3, language: "ruby" }, { scenario: 99, language: "node" }]) {
    const made = report();
    made.cells.push(junk);
    assert.throws(() => toMatrix(made, pins), /no such cell|is no cell/, JSON.stringify(junk));
    assert.equal(verdicts(made, pins).at(-1).result, "fail");
    assert.match(check(made, { languages: ["node"], matrix: matrixText, pins }).problems.join(), /cell/);
    assert.ok(Array.isArray(checkLogs(made, folder(t))));
  }
  const nulls = report();
  nulls.sources.push(null);
  find(nulls, 3, "node").runs = [null];
  assert.equal(verdict(nulls, 3).result, "fail");
  assert.match(checkLogs(nulls, folder(t)).join(), /3, node: a run has no log/);
});

test("without a report, the command says that a full run comes first", (t) => {
  const dir = folder(t);
  assert.throws(
    () => execFileSync(process.execPath, [script, "matrix", join(dir, "report.json")], { stdio: "pipe" }),
    (error) => /[Nn]o report at .*report\.json: a full run must come first/.test(error.stderr.toString()),
  );
  const root = fileURLToPath(new URL("../../..", import.meta.url));
  const planned = (env) =>
    execFileSync("make", ["-n", "-C", root, "conformance-matrix"], { encoding: "utf8", env: { ...process.env, ...env } });
  assert.ok(planned({ CONFORMANCE_CACHE: dir }).includes(`matrix ${dir}/report/report.json`));
  assert.ok(planned({ CONFORMANCE_CACHE: "" }).includes("matrix tests/conformance/.cache/report/report.json"));
});

test("a driver-only report cannot bypass the suites and levels", () => {
  const made = report(LANGUAGES, { kind: "drivers" });
  for (const item of made.cells) item.runs = [{ ...item.runs.at(-1), level: null }];
  assert.equal(verdict(made, 1).result, "fail");
  assert.equal(verdict(made, 5).result, "not_run");
});

test("signed runs need both passing validators at their own level", () => {
  for (const change of [
    run => delete run.validators,
    run => run.validators.pop(),
    run => run.validators.push(run.validators[0]),
    run => run.validators[1] = run.validators[0],
    run => run.validators[0].verdict = "fail",
    run => run.validators[1].level = "B-B",
  ]) {
    const made = report();
    change(find(made, 1, "node").runs[1]);
    assert.equal(verdict(made, 1).result, "fail");
  }
});

test("production checks cover Node scenarios 1 to 8 on the compared image", async () => {
  const { checkProduction } = await import("./ci.mjs");
  const prod = report(["node"], { mode: "prod", pins: parsePins(read("../pins.toml")) });
  prod.cells = prod.cells.slice(0, 8);
  for (const c of prod.cells) {
    for (const run of c.runs.filter(r => r.part === "suite")) run.tests = prod.pins.sources.node.tests[c.scenario];
  }
  checkProduction(prod, prod.image);
  for (const change of [{ image: "other" }, { mode: "dev" }, { cells: [] }]) {
    assert.throws(() => checkProduction({ ...prod, ...change }, prod.image));
  }
  delete prod.cells[0].runs[1].validators;
  assert.throws(() => checkProduction(prod, prod.image));
});

test("only a known faulty example may say so", () => {
  const known = report();
  const node = find(known, 16, "node");
  node.runs[0].result = "faulty";
  assert.equal(verdict(known, 16).result, "fail");
  node.result = "faulty";
  assert.equal(verdict(known, 16).result, "faulty");
  assert.match(toMatrix(known, pins), /^- 16, Node: faulty example: /m);
  const other = report();
  Object.assign(find(other, 16, "python"), { result: "faulty" }).runs[0].result = "faulty";
  assert.equal(verdict(other, 16, "python").result, "fail");
  const text = intoMatrix(matrixText, toMatrix(known, pins));
  assert.deepEqual(check(known, { languages: ["node"], matrix: text, pins }).problems, []);
  // An example that was mended has to change the matrix.
  assert.match(check(report(), { languages: ["node"], matrix: text, pins }).problems.join(), /16, node/);
});

test("our own check must pass in each language, and is never in the table", (t) => {
  const node = (of) => check(of, { languages: ["node"], matrix: intoMatrix(matrixText, toMatrix(report(), pins)), pins });
  const good = report(["node"]);
  assert.deepEqual(node(good).problems, []);
  assert.doesNotMatch(toMatrix(report(), pins), /settings|signing groups/i);
  const missing = { ...good, own: good.own.filter(c => c.check !== "groups") };
  assert.match(node(missing).problems.join(), /Signing groups/);
  const failed = structuredClone(good);
  failed.own[0].result = "fail";
  const silent = structuredClone(good);
  silent.own[0].runs = [];
  for (const own of [[], failed.own, silent.own, [...good.own, ...good.own]]) {
    assert.match(node({ ...good, own }).problems.join(), /signxline's own check\), node: /);
  }
  const dir = withLogs(t, good);
  assert.deepEqual(checkLogs(good, dir), []);
  const shared = structuredClone(good);
  shared.own[0].runs[0].log = good.cells[0].runs[0].log;
  assert.match(checkLogs(shared, dir).join(), /used twice/);
});

test("the matrix names the part of 43 left out and explains the profile example faults", () => {
  const made = report();
  for (const language of LANGUAGES) {
    const cell = find(made, 26, language);
    cell.result = cell.runs[0].result = "faulty";
  }
  const matrix = toMatrix(made, pins);
  assert.match(matrix, /28 \| Shared access \(example 43, web app not run\)/);
  assert.equal(matrix.match(/^- 26, .*: faulty example: .+/gm).length, 4);
});

test("only the listed cells can report a feature not offered", () => {
  const entry = ["33, node", { field: "formulaTabs", reason: "missing" }];
  assert.throws(() => notOffered([entry, entry]));
  assert.throws(() => notOffered([[`${labels.length + 1}, node`, entry[1]]]));
  assert.throws(() => notOffered([["33, other", entry[1]]]));
  const made = report();
  assert.match(toMatrix(made, pins), /^- 33, Node: not offered: .*formulaTabs/m);
  for (const [n, result] of [[33, "pass"], [29, "not_offered"]]) {
    const cell = find(made, n, "node");
    cell.result = cell.runs[0].result = result;
    assert.equal(verdict(made, n).result, "fail");
  }
});
