// What a run found, and what may be said about it (Plan 1.8 spec, sections 3.2
// and 4):
//
//   node results.mjs matrix <report.json> [<matrix.md>]
//
// The report is JSON, with the logs of its runs beside it:
//
//   {"pins": <parsePins>, "sources": [{"language", "commit", "added": [file]}],
//    "image": "sha256:…", "mode": "dev|prod", "kind": "full|partial|weekly|stand_in",
//    "cells": [{"scenario", "language", "result": "pass|fail|not_run|faulty|not_offered", "reason",
//      "runs": [{"part": "suite|driver", "level": "B-T|B-B|null",
//        "result": "pass|fail|not_run|faulty|not_offered", "seconds", "tests": [name], "log": "logs/…txt"}]}],
//    "own": [{"check", "language", "result", "reason", "runs"}]}
//
// `own` has our own checks with the SDKs, for what no example of DocuSign's does.
// They are never in the matrix's table, which is about the examples.
//
// Sealed driver runs also record both validators and the informational
// verapdf verdict (pass, fail or unavailable).
//
// No log is written for two runs. `writeLog` and `writeReport` are given the
// secrets of the run, which `redact` then describes.
//
// `tests` names the tests of DocuSign's suite that ran and passed. One that was
// skipped or failed is not among them.
//
// Every cell is worked out again from its runs. A stored `result` can take a
// pass away, never give one. Whatever a report leaves in doubt is no pass.

import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { isDeepStrictEqual } from "node:util";
import { CLIENTS, LANGUAGES, parsePins } from "./pins.mjs";

export const SCENARIOS = [
  "Embedded signing", "Signing via email", "Send binary documents", "List envelopes", "Envelope info",
  "Envelope recipients", "List envelope documents", "Download a document", "Envelope tab data", "Set tab values",
  "Access code", "Custom field data", "Delete and restore",
  "Bulk send", "Pause signature workflow", "Unpause signature workflow", "Conditional recipients",
  "Scheduled sending", "Delayed routing", "Signing in person", "Document visibility",
  "Embedded sending", "Embedded console",
  "Create a permission profile", "Give a group a profile", "Change one profile setting",
  "Delete a permission profile", "Shared access (example 43, web app not run)",
  "Create a template", "Use a template", "Add a document to a template",
  "Set template tab values", "Responsive signing with formulas",
  "Create a brand", "Apply a brand to an envelope", "Apply a brand to a template",
  "Phone authentication", "Delivery by text", "Delivery by email and text",
];
// Rows in the last published matrix. New scenarios come after them.
export const PUBLISHED = 39;
const NUMBERS = SCENARIOS.map((_, i) => i + 1);
// Our own checks, by what `--scenario` and the drivers call them.
export const OWN = {
  settings: { title: "Account settings (signxline's own check)", languages: LANGUAGES },
  groups: { title: "Signing groups (signxline's own check)", languages: ["node"] },
  smoke: { title: "SDK smoke test", languages: CLIENTS },
};
// The scenario whose envelope or template each of these uses.
export const USES = { 4: 1, 5: 1, 6: 2, 7: 2, 8: 2, 9: 10, 12: 10, 16: 15, 30: 29, 31: 29, 32: 29, 35: 34, 36: 29 };
// Examples with upstream tests, and those repeated for both seal levels.
const SUITE = [1, 2, 10];
const SIGNED = [1, 2, 10, 11];
const NAMES = { node: "Node", python: "Python", java: "Java", csharp: "C#" };
const SHOWN = { pass: "pass", fail: "fail", not_run: "not run", faulty: "faulty example", not_offered: "not offered" };
// Examples that can't work at the pinned commit, whatever the server does. Only
// these cells may say so, and only if the run saw that very fault.
export const FAULTY = {
  "26, node": "the form supplies no profile name and the example ignores every checkbox",
  "26, python": "the worker unpacks the returned profile as a triple after updating it",
  "26, java": "the example changes ten fields at random",
  "26, csharp": "the example writes back the profile without changing a setting",
  "28, csharp": "the lookup parses the optional rate limit reset before checking for null. Web app not run",
  "16, node": "the example gives the workflow under a name that its SDK ignores, so the request has no body",
};

export function notOffered(entries) {
  const cells = {};
  for (const [key, gap] of entries) {
    if (!NUMBERS.some(n => LANGUAGES.some(lang => key === `${n}, ${lang}`)) ||
        Object.hasOwn(cells, key) || Object.hasOwn(FAULTY, key)) {
      throw new Error("unknown or repeated cell: " + key);
    }
    cells[key] = gap;
  }
  return cells;
}

export const NOT_OFFERED = notOffered(LANGUAGES.map(lang => [`33, ${lang}`, {
  field: "formulaTabs", reason: "The server refuses formulaTabs. The form also needs merged cells.",
}]));

const here = (path) => fileURLToPath(new URL(path, import.meta.url));
const MATRIX = here("../../../docs/compat/matrix.md");
const ownPins = () => parsePins(readFileSync(here("../pins.toml"), "utf8"));

// The runs that a cell needs, each once.
export function required(scenario) {
  if (!NUMBERS.includes(scenario)) {
    throw new Error(`no such scenario: ${scenario}`);
  }
  const levels = SIGNED.includes(scenario) ? ["B-T", "B-B"] : [null];
  const drivers = levels.map((level) => ({ part: "driver", level }));
  return SUITE.includes(scenario) ? [{ part: "suite", level: null }, ...drivers] : drivers;
}

// How much a run may claim. `named` is an image given by SIGNXLINE_IMAGE, which
// may be another program than this checkout.
export function kindOf({ languages, scenario, named, standIn, weekly }) {
  if (weekly || standIn) {
    return weekly ? "weekly" : "stand_in";
  }
  const all = [...LANGUAGES, ...CLIENTS].every((language) => languages.includes(language));
  return all && !scenario && !named ? "full" : "partial";
}

// --- Cells

const list = (value) => (Array.isArray(value) ? value : []);
const cellsFor = (report, scenario, language) =>
  list(report.cells).filter((cell) => cell?.scenario === scenario && cell?.language === language);
const isCell = (cell) => NUMBERS.includes(cell?.scenario) && LANGUAGES.includes(cell?.language);
const nameCell = (cell) =>
  cell && typeof cell === "object" ? `${cell.scenario}, ${cell.language}: there is no such cell` : `${cell} is no cell`;
const nameOf = ({ part, level }) => (level ? `${part} ${level}` : part);
const runsOf = (report) => [...list(report.cells), ...list(report.own)].flatMap((cell) => list(cell?.runs));
const isLog = (path) => typeof path === "string" && /^logs\/\w[\w.-]*\.txt$/.test(path);

// The logs that more than one run of the report names.
function sharedLogs(report) {
  const seen = new Set();
  const shared = new Set();
  for (const run of runsOf(report)) {
    if (isLog(run?.log)) {
      (seen.has(run.log) ? shared : seen).add(run.log);
    }
  }
  return shared;
}

// Whether the examples of this language were those of the pins.
function sourceIsPinned(report, language, pins) {
  const [source, ...more] = list(report.sources).filter((entry) => entry?.language === language);
  const { commit, added } = pins.sources[language];
  const listed = Array.isArray(source?.added) && source.added.every((file) => added.includes(file));
  return more.length === 0 && source?.commit === commit && listed;
}

export function validSeal(rows, level) {
  return Array.isArray(rows) && rows.length === 2 && ["pyhanko", "dss"].every(name =>
    rows.some(row => row?.validator === name && row.verdict === "pass" && row.level === level));
}

// A known fault or refusal is settled but does not count as a pass.
export const isSettled = ({ result }) => result === "pass" || result === "faulty" || result === "not_offered";

// Why this run is no pass, or nothing.
function fault(run, scenario, language, pins) {
  const key = `${scenario}, ${language}`;
  const allowed = NOT_OFFERED[key] ? ["not_offered"] : FAULTY[key] ? ["pass", "faulty"] : ["pass"];
  if (!allowed.includes(run.result)) {
    return "didn't pass";
  }
  if (!isLog(run.log)) {
    return "has no log";
  }
  if (!(Number.isFinite(run.seconds) && run.seconds >= 0)) {
    return "has no time";
  }
  if (run.level && !validSeal(run.validators, run.level)) {
    return "has no matching pair of passing seal validators";
  }
  if (run.part === "suite") {
    const pinned = pins.sources[language].tests?.[scenario] ?? [];
    if (pinned.length === 0) {
      return "has no test that pins.toml names";
    }
    if (!Array.isArray(run.tests) || !isDeepStrictEqual([...run.tests].sort(), [...pinned].sort())) {
      return "didn't run exactly the pinned tests";
    }
  }
}

// `{result, reason}` for one cell. The reasons are fixed texts: they go into the
// matrix, where no path or time of a run may stand.
function judge(report, scenario, language, pins) {
  const answer = (result, reason = "") => ({ result, reason });
  const cells = cellsFor(report, scenario, language);
  if (cells.length > 1) {
    return answer("fail", "it is in the report twice");
  }
  // Stand-in envelopes take the place of the source scenarios. Such a report is
  // never compared with the matrix, and never reaches it.
  const source = report.kind === "stand_in" ? undefined : USES[scenario];
  if (source && judge(report, source, language, pins).result !== "pass") {
    return answer("not_run", `scenario ${source} didn't pass`);
  }
  if (cells.length === 0) {
    return answer("not_run", "it is not in the report");
  }
  const [cell] = cells;
  if (!sourceIsPinned(report, language, pins)) {
    return answer("fail", "the examples were not those of the pinned commit");
  }
  const runs = list(cell.runs);
  if (runs.every((run) => run?.result === "not_run")) {
    return cell.result === "fail" ? answer("fail", "the report says that it failed") : answer("not_run", "nothing was run");
  }
  const needed = required(scenario);
  for (const need of needed) {
    const found = runs.filter((run) => run?.part === need.part && run?.level === need.level);
    if (found.length !== 1) {
      return answer("fail", `${nameOf(need)} is ${found.length === 0 ? "missing" : "there twice"}`);
    }
    const why = sharedLogs(report).has(found[0].log)
      ? "shares its log with another run"
      : fault(found[0], scenario, language, pins);
    if (why) {
      return answer("fail", `${nameOf(need)} ${why}`);
    }
  }
  if (runs.length !== needed.length) {
    return answer("fail", "it has a run that the scenario doesn't have");
  }
  if (runs.some(run => run.result === "not_offered")) {
    return cell.result === "not_offered" && runs.every(run => run.result === cell.result)
      ? answer(cell.result, NOT_OFFERED[`${scenario}, ${language}`].reason)
      : answer("fail", "the report and its runs disagree on the refusal");
  }
  if (cell.result === "faulty" || runs.some((run) => run.result === "faulty")) {
    return cell.result === "faulty" && runs.every((run) => run.result === "faulty")
      ? answer("faulty", FAULTY[`${scenario}, ${language}`])
      : answer("fail", "the report and its runs disagree on a faulty example");
  }
  if (cell.result !== "pass") {
    return answer(cell.result === "not_run" ? "not_run" : "fail", "the report doesn't say that it passed");
  }
  return answer("pass");
}

// Each cell of the report's languages, worked out from its runs.
export function verdicts(report, pins = ownPins()) {
  return list(report.cells).map((cell) => ({
    scenario: cell?.scenario,
    language: cell?.language,
    ...(isCell(cell)
      ? judge(report, cell.scenario, cell.language, pins)
      : { result: "fail", reason: "there is no such cell" }),
  }));
}

// What is wrong with the cells of these languages: each scenario once, no other.
function cellProblems(report, languages) {
  const problems = [];
  for (const language of languages) {
    for (const scenario of NUMBERS) {
      const { length } = cellsFor(report, scenario, language);
      if (length !== 1) {
        problems.push(`${scenario}, ${language}: ${length === 0 ? "not in the report" : "in the report twice"}`);
      }
    }
  }
  return [...problems, ...list(report.cells).filter((cell) => !isCell(cell)).map(nameCell)];
}

// What is wrong with our own checks in these languages: each once, and passed.
export function ownProblems(report, languages, only) {
  return Object.entries(OWN).flatMap(([check, { title, languages: supported }]) => languages.flatMap((language) => {
    if ((only && only !== check) || !supported.includes(language)) return [];
    const found = list(report.own).filter((own) => own?.check === check && own?.language === language);
    const [own] = found;
    const passed = found.length === 1 && own.result === "pass" && list(own.runs).length === 1 &&
      own.runs[0].result === "pass" && isLog(own.runs[0].log);
    return passed ? [] : [`${title}, ${language}: ${own ? "didn't pass" : "not in the report"}`];
  }));
}

// Why this is not a full run of the pins.
function notFull(report, pins) {
  const problems = [];
  if (report.kind !== "full") {
    problems.push(`its kind is ${report.kind}`);
  }
  if (report.mode !== "dev") {
    problems.push(`its server ran in the mode ${report.mode}`);
  }
  // Podman gives the ID without the name of the hash.
  if (!/^(sha256:)?[0-9a-f]{64}$/.test(report.image)) {
    problems.push("it doesn't say which image was tested");
  }
  if (!isDeepStrictEqual(report.pins, pins)) {
    problems.push("its pins are not those of pins.toml");
  }
  for (const language of LANGUAGES.filter((language) => !sourceIsPinned(report, language, pins))) {
    problems.push(`the examples for ${language} were not those of the pinned commit`);
  }
  return [...problems, ...cellProblems(report, LANGUAGES)];
}

// --- The matrix

const BEGIN = "<!-- conformance:begin -->\n";
const END = "<!-- conformance:end -->";
const EMPTY = "No full run has been made";

// The lines of the block that name what was tested.
function heading(report, pins) {
  const commits = LANGUAGES.map((language) => `${NAMES[language]} \`${pins.sources[language].commit}\``);
  return [
    `From a full run of the image \`sha256:${String(report.image).replace(/^sha256:/, "")}\`, in dev mode.`,
    `Examples at these commits: ${commits.join(", ")}.`,
  ];
}

// What the marked block of the matrix gets. Only a full run of the pins gives
// it, and the same report always the same.
export function toMatrix(report, pins = ownPins()) {
  const problems = [...notFull(report, pins), ...ownProblems(report, [...LANGUAGES, ...CLIENTS])];
  if (problems.length > 0) {
    throw new Error(`not a full run of the pins:\n  ${problems.join("\n  ")}`);
  }
  const all = NUMBERS.map((scenario) => LANGUAGES.map((language) => judge(report, scenario, language, pins)));
  const row = (cells) => `| ${cells.join(" | ")} |`;
  const reasons = all.flatMap((cells, i) =>
    cells.flatMap(({ result, reason }, j) =>
      result === "pass" ? [] : [`- ${i + 1}, ${NAMES[LANGUAGES[j]]}: ${SHOWN[result]}: ${reason}`],
    ),
  );
  return [
    ...heading(report, pins),
    "",
    row(["#", "Scenario", ...LANGUAGES.map((language) => NAMES[language])]),
    "|---|----------|------|--------|------|----|",
    ...all.map((cells, i) => row([i + 1, SCENARIOS[i], ...cells.map(({ result }) => SHOWN[result])])),
    ...(reasons.length > 0 ? ["", ...reasons] : []),
    "",
  ].join("\n");
}

// The text before the block, the block, and the text after it.
function parts(text) {
  const [before, rest, ...more] = text.split(BEGIN);
  const [block, after, ...ends] = rest?.split(END) ?? [];
  if (after === undefined || more.length > 0 || ends.length > 0 || before.includes(END)) {
    throw new Error("matrix.md needs one marked block for the conformance results");
  }
  return [before, block, after];
}

// The text of the matrix with `block` in the marked place.
export function intoMatrix(text, block) {
  const [before, , after] = parts(text);
  return `${before}${BEGIN}${block}${END}${after}`;
}

// What the matrix says, by "<scenario>, <language>". Empty before the first full run.
function table(text) {
  const [, block] = parts(text);
  const said = new Map();
  if (block.startsWith(EMPTY)) {
    return said;
  }
  for (const line of block.split("\n")) {
    const [, number, ...cells] = line.split("|").map((part) => part.trim()).slice(0, -1);
    if (NUMBERS.includes(Number(number)) && cells.length === LANGUAGES.length + 1) {
      cells.slice(1).forEach((shown, i) => {
        if (Object.values(SHOWN).includes(shown)) {
          said.set(`${number}, ${LANGUAGES[i]}`, shown);
        }
      });
    }
  }
  if (said.size === PUBLISHED * LANGUAGES.length &&
      NUMBERS.slice(0, PUBLISHED).every(n => LANGUAGES.every(lang => said.has(`${n}, ${lang}`)))) return said;
  if (said.size !== NUMBERS.length * LANGUAGES.length) {
    throw new Error("the table of the conformance results in matrix.md can't be read");
  }
  return said;
}

// Holds a report against the matrix. `release` needs a full run in which all cells
// are settled, with its logs in `folder`, and the matrix of that image and those
// commits; `languages` compares only the cells of those. `problems` is empty if
// all is well; `compared` counts the cells that the matrix says something about,
// which is none before the first full run.
export function check(report, { release, languages, folder, matrix = readFileSync(MATRIX, "utf8"), pins = ownPins() }) {
  if (!release && !languages?.length) {
    throw new Error("check needs release or languages");
  }
  const unknown = list(languages).find((language) => ![...LANGUAGES, ...CLIENTS].includes(language));
  if (unknown) {
    throw new Error(`no such language: ${unknown}`);
  }
  const selected = release ? [...LANGUAGES, ...CLIENTS] : languages;
  const wanted = selected.filter(language => LANGUAGES.includes(language));
  const problems = release ? notFull(report, pins) : cellProblems(report, wanted);
  if (!release && !["full", "partial"].includes(report.kind)) {
    problems.push(`a ${report.kind} report isn't compared with the matrix`);
  }
  if (!release && report.mode !== "dev") {
    problems.push(`a report of the mode ${report.mode} isn't compared with the matrix`);
  }
  problems.push(...ownProblems(report, selected));
  for (const language of selected.filter(language => CLIENTS.includes(language))) {
    const sdk = pins.clients[language].sdk;
    if (report.pins?.clients?.[language]?.sdk !== sdk || !matrix.includes("`" + sdk + "`")) {
      problems.push(language + ": report and matrix must name " + sdk);
    }
  }
  const said = table(matrix);
  if (release && said.size === 0) {
    problems.push("the matrix holds no full run yet");
  } else if (release && said.size !== NUMBERS.length * LANGUAGES.length) {
    problems.push("the matrix lacks results for some scenarios");
  } else if (release && !parts(matrix)[1].startsWith(`${heading(report, pins).join("\n")}\n`)) {
    problems.push("the matrix names another image or other commits than this report");
  }
  if (release) {
    problems.push(...(folder ? checkLogs(report, folder) : ["a release needs the folder with the report's logs"]));
  }
  let compared = 0;
  for (const scenario of NUMBERS) {
    for (const language of wanted) {
      const { result, reason } = judge(report, scenario, language, pins);
      const key = `${scenario}, ${language}`;
      if (release && !isSettled({ result })) {
        problems.push(`${key}: ${SHOWN[result]}: ${reason}`);
      }
      if (said.has(key)) {
        compared++;
        if (said.get(key) !== SHOWN[result]) {
          problems.push(`${key}: the matrix says ${said.get(key)}, this run says ${SHOWN[result]}`);
        }
      }
    }
  }
  return { problems, compared };
}

// --- What is kept

const GONE = "[removed]";
const MOST_ROUNDS = 20;

// Two layers. First the run's own secrets, by their exact values, however they
// are written. Then patterns, for what the harness doesn't know. Patterns will
// always miss some form, so the harness must pass `redact` every secret that it
// holds or reads:
//
//   - access codes
//   - access and refresh tokens, JWT assertions and authorization codes
//   - the tokens of signing and download links, read from mails and answers
//   - private keys and the master key, as `keySecrets` gives them
//   - passwords, client secrets and session cookies
//
// A secret is at least 6 characters long without its spaces, as a shorter one
// can't be told from ordinary text: the harness makes its access codes at least
// that long, with a digit.
export const SHORTEST_SECRET = 6;

// What to remove of a key: the whole, and each line of its base64. A last line
// that is too short for a secret is left out. So it stays in a text that has
// it alone, where it gives nothing away; in the whole key it goes.
export function keySecrets(key) {
  const lines = key.split("\n").map((line) => line.trim());
  return [key, ...lines.filter((line) => line.length >= SHORTEST_SECRET && !line.startsWith("-"))];
}

const NAMED = {
  amp: "&", lt: "<", gt: ">", quot: '"', apos: "'",
  sol: "/", plus: "+", equals: "=", lowbar: "_", hyphen: "-", dash: "-", period: ".",
};
const ESCAPES = [
  [
    /&(?:#(\d{1,7})|#x([0-9a-f]{1,6})|(amp|lt|gt|quot|apos|sol|plus|equals|lowbar|hyphen|dash|period));/gi,
    (entity, decimal, hex, name) => {
      const code = decimal ? Number(decimal) : parseInt(hex, 16);
      return name ? NAMED[name.toLowerCase()] : code <= 0x10ffff ? String.fromCodePoint(code) : entity;
    },
  ],
  [/\\{1,16}(?:u([0-9a-f]{4})|x([0-9a-f]{2}))/gi, (_, long, short) => String.fromCharCode(parseInt(long ?? short, 16))],
  // Line breaks as JSON writes them, and the backslashes of other escapes.
  [/\\{1,16}[nrt]?/g, () => ""],
];

// Takes what URLs, JSON and HTML add out of a text. Each step replaces what it
// finds with the text that its function gives. All white space goes, so that a
// secret broken over lines is whole again.
const UNDONE = [
  ...ESCAPES,
  [/%25(?=[0-9a-fA-F]{2})/g, () => "%"],
  [
    // One character in UTF-8.
    /%(?:[0-7][0-9a-f]|[cd][0-9a-f]%[89ab][0-9a-f]|e[0-9a-f](?:%[89ab][0-9a-f]){2}|f[0-7](?:%[89ab][0-9a-f]){3})/gi,
    (code) => {
      try {
        return decodeURIComponent(code);
      } catch {
        return code;
      }
    },
  ],
  // Those that were inside the URL encoding.
  ...ESCAPES,
  // Two strings that are joined.
  [/["'`]\s*\+\s*["'`]/g, () => ""],
  [/\s+/g, () => ""],
];

// Quoted-printable, as in mails: `=` before a line break that isn't one, and
// before each byte in hex. That is a second way to read a text, as base64 can
// have a `=` at the end of a line too.
const PRINTABLE = /=(?:\r?\n|(?:\\{1,8}r)?\\{1,8}n|([0-9a-f]{2}))/i;
const UNDONE_IN_MAILS = [[new RegExp(PRINTABLE, "gi"), (_, hex) => (hex ? `%${hex}` : "")], ...UNDONE];

// The text without all that, and for each of its characters where it starts and
// ends in the original.
function undo(text, steps = UNDONE) {
  let plain = text;
  let from = Array.from({ length: text.length }, (_, i) => i);
  let to = from.map((i) => i + 1);
  for (const [pattern, give] of steps) {
    let out = "";
    const starts = [];
    const ends = [];
    let done = 0;
    const keep = (until) => {
      out += plain.slice(done, until);
      for (; done < until; done++) {
        starts.push(from[done]);
        ends.push(to[done]);
      }
    };
    for (const found of plain.matchAll(pattern)) {
      keep(found.index);
      const instead = give(...found);
      done = found.index + found[0].length;
      for (let i = 0; i < instead.length; i++) {
        out += instead[i];
        starts.push(from[found.index]);
        ends.push(to[done - 1]);
      }
    }
    keep(plain.length);
    [plain, from, to] = [out, starts, ends];
  }
  return { plain, from, to };
}

export const isLongEnough = (secret) => typeof secret === "string" && undo(secret).plain.length >= SHORTEST_SECRET;

// Whether a form can be found in the replacement, or where some follow each
// other. Then it would be found again and again.
const isInGone = (form) => GONE.repeat(Math.ceil(form.length / GONE.length) + 1).includes(form);

// What a secret is looked for as, after `undo`.
function formsOf(secret) {
  if (!isLongEnough(secret)) {
    throw new Error(`a secret to remove must be a text of at least ${SHORTEST_SECRET} characters`);
  }
  if (isInGone(undo(secret).plain)) {
    throw new Error(`a secret to remove can't be a part of the replacement, ${GONE}`);
  }
  // As a form writes spaces.
  const forms = [secret, secret.replaceAll(" ", "+")];
  const bytes = Buffer.from(secret);
  for (const encoding of ["base64", "base64url"]) {
    forms.push(bytes.toString(encoding));
    // Within a longer text, as in a Basic header, a secret starts at one of
    // three places. These are the characters that only its own bytes decide.
    for (const offset of [0, 1, 2]) {
      const moved = Buffer.concat([Buffer.alloc(offset), bytes]).toString(encoding);
      forms.push(moved.slice(Math.ceil((offset * 8) / 6), Math.floor(((offset + bytes.length) * 8) / 6)));
    }
  }
  return forms.map((form) => undo(form).plain).filter((form) => form.length >= SHORTEST_SECRET && !isInGone(form));
}

function removeKnown(text, forms) {
  if (forms.size === 0) {
    return text;
  }
  const found = [];
  for (const steps of PRINTABLE.test(text) ? [UNDONE, UNDONE_IN_MAILS] : [UNDONE]) {
    const { plain, from, to } = undo(text, steps);
    for (const form of forms) {
      for (let at = plain.indexOf(form); at >= 0; at = plain.indexOf(form, at + form.length)) {
        found.push([from[at], to[at + form.length - 1]]);
      }
    }
  }
  let out = "";
  let done = 0;
  let last = -1;
  for (const [start, end] of found.sort((a, b) => a[0] - b[0] || b[1] - a[1])) {
    if (start >= last) {
      out += text.slice(done, start) + GONE;
    }
    done = last = Math.max(last, end);
  }
  return out + text.slice(done);
}

// What a token is written with, also URL-encoded. `%` is a character like the
// others: a pattern that can read a text in two ways takes exponential time.
const CHAR = String.raw`[A-Za-z0-9_.~+/=%-]`;
// Where a token was certainly broken: a backslash ends the line, or two strings
// are joined.
const JOINED = String.raw`(?:\\\r?\n|["'\x60]\s*\+\s*["'\x60])[ \t]*`;
// A token that was only broken over lines goes on in the next one: with 8 or
// more such characters, a letter and a digit among them, whatever follows, or
// with others if nothing follows. A date at the start of a line is no part of it.
const BREAK = String.raw`(?:\r?\n|\\r\\n|\\n)[ \t]*`;
const DIGIT = String.raw`(?=[A-Za-z_.~+/=%-]*[0-9])`;
const LAST = String.raw`(?=[ \t]*(?:$|[\r\n"'<>,;)&}\]]|\\[rn"]))`;
const LETTER = String.raw`(?=[0-9_.~+/=%-]*[A-Za-z])`;
const MORE =
  `(?:${JOINED}${CHAR}+|${BREAK}` +
  String.raw`(?!\d{4}-\d\d)` +
  `(?:(?=${CHAR}{8})${DIGIT}${LETTER}${CHAR}+|(?:(?=${CHAR}{16})|${DIGIT})${CHAR}+${LAST}))*`;
const VALUE = `${CHAR}+${MORE}`;
// Backslashes are counted, as any number of them would take quadratic time.
const SLASH = String.raw`(?:/|\\{1,8}/|\\{1,8}u002F|%2F|%252F)`;
const SPACE = String.raw`(?:\s|\+|%20|%2520|\\n)`;
// A name can follow an encoded character, such as %22.
const START = String.raw`(?:(?<![A-Za-z])|(?<=%[0-9A-F]{2}))`;
const QUOTE = String.raw`(?:\\{0,16}["']|%22)`;
const IS = String.raw`(?:=>?|:|%3D|%3A|%253D)`;
const ACCESS_CODE = "access(?:[ _+-]|%20)?code";
const SECRET = `(?:${ACCESS_CODE}|access_?token|refresh_?token|id_?token|client_?secret|code_?verifier|assertion)`;

const long = (value, at) => value.replace(/\\[rn]|\s/g, "").length >= at;
// Such as ECONNREFUSED or ERR_MODULE_NOT_FOUND, an HTTP status, or a number of
// .NET's. The exit code of a program can be any number.
const isErrorCode = (value, before = "") =>
  /^(E[A-Z]+|[A-Z]+(_[A-Z0-9]+)+|\d{1,3}|0x[0-9a-fA-F]{1,8})\.?$/.test(value) ||
  (/^exit/i.test(before) && /^-?\d{1,10}\.?$/.test(value));

// Each rule has what stays in its first group and what goes in its last. A third
// function says whether it is a secret at all; it gets that and what is before it.
const RULES = [
  [`(${SLASH}console${SLASH}(?:open|visit)${SLASH})(${VALUE})`],
  // Signing and download links. A link's token has 43 characters, so after that
  // many the next line is no part of it. A short path is no link.
  [
    `(${SLASH}(?:s|signing${SLASH}(?:view|d))${SLASH}(?:(?:${JOINED}|${BREAK})(?=${CHAR}{16}))?)` +
      `([A-Za-z0-9_-]{43}${CHAR}*|${VALUE})`,
    (value) => long(value, 16),
  ],
  [String.raw`(Cookie["']?\s*[:=]\s*)([^\r\n]+)`],
  [String.raw`(Authorization${QUOTE}?\s*[:=]\s*${QUOTE}?(?:Bearer|Basic)${SPACE}+)(${VALUE})`],
  // Without its header, "Bearer" is also a word of ordinary text.
  [`(Bearer${SPACE}+)(${VALUE})`, (value) => long(value, 8) && /[^a-z.]/.test(value)],
  // Codes and tokens by their names, in quotes and without.
  [String.raw`(${START}${SECRET}${QUOTE}?\s*${IS}\s*(\\{0,16}["']))((?:(?!\2)(?:\\.|[^\r\n\\]))+${MORE})`],
  [String.raw`(${START}${SECRET}(?:%22)?(?:=|%3D|%3A|%253D)%22)((?:(?!%22)[^\s&"'])+)`],
  [String.raw`(${START}${SECRET}${QUOTE}?\s*${IS}\s*)(?!%22)([^\s"'&,;{}()\[\]<>\\]+${MORE})`],
  // In a sentence or after a flag. Only with a digit: "the access code is wrong".
  [
    String.raw`(${ACCESS_CODE}(?:[ \t]+is)?[ \t]+["']?)(${VALUE})`,
    (value) => long(value, 4) && /\d/.test(value),
  ],
  // "token" at the end of any name, and "bearer" as one.
  [
    String.raw`((?:token|bearer)(?![A-Za-z0-9_])${QUOTE}?\s*${IS}\s*(?:\\{0,16}["'\x60])?)(${VALUE})`,
    (value) => long(value, 16) || (long(value, 8) && /\d/.test(value)),
  ],
  // Authorization codes, and the access code as the signing app sends it. "code"
  // is also the name of an error's code.
  [`((?:[?&]|&amp;|%3F|%26)code(?:=|%3D))(${VALUE})`],
  [
    String.raw`(\\{0,16}["'](?:authorization_?)?code\\{0,16}["']\s*:\s*(\\{0,16}["']))((?:(?!\2)(?:\\.|[^\r\n\\]))+${MORE})`,
    (value) => !isErrorCode(value),
  ],
  [
    String.raw`((?:(?<![A-Za-z0-9_])|(?<=%[0-9A-F]{2}))(?:authorization[_ -]?|exit )?code${QUOTE}?\s*${IS}\s*` +
      String.raw`(?:\\{0,16}["'\x60])?)(${VALUE})`,
    (value, before) => !isErrorCode(value, before) && (/\d/.test(value) || long(value, 16)),
  ],
  // JWTs, wherever they stand. They begin with `{"` in base64.
  [
    String.raw`((?:(?<![A-Za-z0-9_-])|(?<=%[0-9A-F]{2})))(eyJ${CHAR}*${MORE})`,
    (value) => /\.|%2E/i.test(value) || long(value, 30),
  ],
].map(([pattern, secret = () => true]) => ({ pattern: new RegExp(pattern, "gi"), secret }));

const removePatterns = (text) =>
  RULES.reduce(
    (all, { pattern, secret }) =>
      all.replace(pattern, (match, ...found) => {
        const value = found.slice(0, -2).at(-1);
        const before = match.slice(0, match.length - value.length);
        return secret(value, before) ? before + GONE : match;
      }),
    text,
  );

// Gives `redact` for these secrets. For many texts, as the forms of the secrets
// are then worked out only once.
function redactor(secrets) {
  const forms = new Set(secrets.flatMap(formsOf));
  return (text) => {
    // What is removed can show a pattern or a secret in what is left, which can
    // also begin or end within the replacement. Two rounds are usual.
    let clean = String(text);
    for (let round = 0; round < MOST_ROUNDS; round++) {
      const last = clean;
      clean = removePatterns(removeKnown(last, forms));
      if (clean === last) {
        return clean;
      }
    }
    // Nobody knows what is still in it.
    return GONE;
  };
}

// The text without the run's `secrets`, and without signing and download links,
// tokens, and access and authorization codes. A second time changes nothing.
export const redact = (text, secrets = []) => redactor(secrets)(text);

// Forgetting the secrets must not look like having none.
function needSecrets(secrets) {
  if (!Array.isArray(secrets)) {
    throw new Error("the list of the run's secrets is needed, empty if it has none");
  }
}

// Writes a log of the report in `folder`, which no other run may have written.
// Nothing is written before `redact`.
export function writeLog(folder, path, text, secrets) {
  needSecrets(secrets);
  if (!isLog(path)) {
    throw new Error(`not the path of a log: ${path}`);
  }
  const clean = redact(text, secrets);
  mkdirSync(join(folder, "logs"), { recursive: true });
  try {
    writeFileSync(join(folder, path), clean, { flag: "wx" });
  } catch (error) {
    throw error.code === "EEXIST" ? new Error(`${path}: the log is used twice`) : error;
  }
}

export function writeReport(folder, report, secrets) {
  needSecrets(secrets);
  const clean = redactor(secrets);
  const text = `${JSON.stringify(report, (_, value) => (typeof value === "string" ? clean(value) : value), 2)}\n`;
  mkdirSync(folder, { recursive: true });
  writeFileSync(join(folder, "report.json"), text);
}

// What is wrong with the logs beside a report.
export function checkLogs(report, folder) {
  const twice = [...sharedLogs(report)].map((log) => `${log}: the log is used twice`);
  return twice.concat(
    [...list(report.cells), ...list(report.own)].flatMap((cell) =>
      list(cell?.runs).flatMap((run) => {
        const log = run?.log;
        if (!isLog(log)) {
          return [`${cell.scenario ?? cell.check}, ${cell.language}: a run has no log`];
        }
        if (!existsSync(join(folder, log))) {
          return [`${log}: no such log`];
        }
        const text = readFileSync(join(folder, log), "utf8");
        return redact(text) === text ? [] : [`${log}: is not redacted`];
      }),
    ),
  );
}

async function main([command, file, target = MATRIX, ...rest]) {
  if (command !== "matrix" || !file || rest.length > 0) {
    throw new Error("usage: node results.mjs matrix <report.json> [<matrix.md>]");
  }
  if (!existsSync(file)) {
    throw new Error(
      `There is no report at ${file}: a full run must come first ` +
        "(make conformance-prepare, then make conformance).",
    );
  }
  const report = JSON.parse(readFileSync(file, "utf8"));
  const problems = checkLogs(report, dirname(resolve(file)));
  if (problems.length > 0) {
    throw new Error(problems.join("\n"));
  }
  const table = toMatrix(report);
  const { readCheckout } = await import("./checkout.mjs");
  if (report.namedImage || report.content !== (await readCheckout(here("../../.."), true)).content) {
    throw new Error("Run full conformance again for this checkout.");
  }
  writeFileSync(target, intoMatrix(readFileSync(target, "utf8"), table));
  console.log("The table is written.");
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main(process.argv.slice(2)).catch(error => {
    console.error(error.message);
    process.exitCode = 1;
  });
}
