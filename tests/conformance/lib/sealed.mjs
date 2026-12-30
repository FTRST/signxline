import { mkdir, writeFile, copyFile } from "node:fs/promises";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { docker, run } from "./command.mjs";
import { OWN, SCENARIOS, required, USES, validSeal } from "./results.mjs";

export function orderOf(scenario, prod) {
  if (Object.hasOwn(OWN, scenario ?? "")) return [];
  if (scenario) return [USES[scenario], Number(scenario)].filter(Boolean);
  const first = [1, 2, 3, 4, 5, 6, 7, 8];
  return prod ? first : [...first, 10, 9, ...SCENARIOS.map((_, i) => i + 1).slice(10)];
}

// Each server has its own envelopes. A dependent needs every part of its
// source cell to have passed, including any run on the previous server.
export async function runParts(cells, level, perform, progress) {
  const envelopes = new Map();
  for (const { cell, logs } of cells) {
    const number = cell.scenario;
    const sourceNumber = USES[number];
    const why = !perform ? "no runner" : sourceNumber && !envelopes.has(sourceNumber)
      ? `scenario ${sourceNumber} didn't pass` : "";
    for (const part of required(number)) {
      if ((part.level === "B-B") !== (level === "B-B")) continue;
      const name = [cell.language, number, part.part, part.level].filter(Boolean).join(" ");
      if (why) {
        Object.assign(cell, { result: "not_run", reason: why });
        progress(name + ": skipped");
        continue;
      }
      const done = await perform(number, part, envelopes);
      logs.push(done);
      cell.runs.push(done.entry);
      if (done.entry.result !== "pass") {
        cell.result = ["faulty", "not_offered"].includes(done.entry.result) ? done.entry.result : "fail";
        cell.reason ||= done.reason;
      }
      progress(name + ": " + done.entry.result);
    }
    if (cell.result !== "pass") envelopes.delete(number);
  }
}

// The checks of our own that a run has.
export function ownOf(scenario, prod, language = "node") {
  return prod ? [] : Object.keys(OWN).filter(check =>
    (!scenario || scenario === check) && OWN[check].languages.includes(language));
}

// They come after the examples, as they change the account.
export async function runOwn(checks, perform, progress) {
  for (const { cell, logs } of checks) {
    const name = `${cell.language} ${cell.check}`;
    if (!perform) {
      Object.assign(cell, { result: "not_run", reason: "no runner" });
      progress(name + ": skipped");
      continue;
    }
    const done = await perform(cell.check, { part: "driver", level: null }, new Map());
    logs.push(done);
    cell.runs.push(done.entry);
    Object.assign(cell, { result: done.entry.result, reason: done.reason });
    progress(name + ": " + done.entry.result);
  }
}

const rows = text => text.toString().trim().split("\n").map(line => JSON.parse(line));

export function suiteTests(stdout, status) {
  let tests;
  try {
    tests = rows(stdout);
  } catch {
    throw new Error("suite gave no readable results (exit " + status + ")");
  }
  if (status !== 0 || tests.some(test => !test.name || test.result !== "pass")) {
    throw new Error("suite failed or skipped a test");
  }
  return tests.map(test => test.name);
}

const script = name => fileURLToPath(new URL("../../validators/" + name + ".sh", import.meta.url));

export async function prepareValidators() {
  for (const name of ["pyhanko", "dss", "verapdf"]) {
    try {
      await run(script("image"), [name], { timeout: 1_800_000 });
    } catch (error) {
      if (name !== "verapdf") throw error;
      console.warn("Could not prepare veraPDF:", error.message);
    }
  }
}

export async function validate(pdf, dir, level, log, execute = run) {
  const options = { check: false, timeout: 300_000, env: { ...process.env, VALIDATORS_OFFLINE: "1" } };
  const args = [pdf, "--trust", join(dir, "trust"), "--crl", join(dir, "crl"), "--level", level];

  let verapdf = "unavailable";
  try {
    const info = await execute(script("verapdf"), [pdf], options);
    log(info.stdout.toString());
    const [row] = rows(info.stdout);
    if (row.validator === "verapdf" && ["pass", "fail"].includes(row.verdict)) verapdf = row.verdict;
  } catch {
    log("No veraPDF verdict.");
  }
  let answer, validators;
  try {
    answer = await execute(script("validate"), args, options);
    log(answer.stdout.toString());
    if (answer.stderr) log(answer.stderr);
    validators = rows(answer.stdout);
  } catch (error) {
    throw Object.assign(error, { verapdf });
  }
  if (answer.status !== 0 || !validSeal(validators, level)) {
    throw Object.assign(new Error("combined file failed validation at " + level), { verapdf });
  }
  return { validators, verapdf };
}

export function checkPages(pages, ids, envelopeId) {
  const compact = text => text.toLowerCase().replace(/[^a-z0-9]/g, "");
  const documents = ids.flatMap(id => pages[id]);
  if (!compact(documents.join("")) || !compact(pages.certificate.join("")).includes(compact(envelopeId)) ||
      JSON.stringify(pages.combined.map(compact)) !== JSON.stringify([...documents, ...pages.certificate].map(compact))) {
    throw new Error("wrong sealed envelope");
  }
}

// Export from the server that actually sealed this file. Only public material
// belongs in the validator mounts, never the examples' trust folder.
export async function checkSeal(project, dir, api, envelopeId, level, log, inspect) {
  const folder = join(dir, "validation");
  const pdf = join(folder, "combined.pdf");
  const keys = what => docker(["exec", project + "-server-1", "signxline", "--config",
    "/etc/signxline/config.yaml", "keys", "export-" + what]);
  await mkdir(join(folder, "trust"), { recursive: true });
  await mkdir(join(folder, "crl"), { recursive: true });
  const path = "/envelopes/" + envelopeId + "/documents";
  const { envelopeDocuments } = await api.get(path);
  const ids = envelopeDocuments.map(doc => doc.documentId).filter(id => id !== "certificate");
  const files = { combined: await api.file(path + "/combined?certificate=true") };
  for (const id of [...ids, "certificate"]) files[id] = await api.file(path + "/" + id);
  checkPages(await inspect("inspect", { files }), ids, envelopeId);
  await writeFile(pdf, Buffer.from(files.combined, "base64"));
  await writeFile(join(folder, "trust/seal.pem"), await keys("ca") + "\n");
  await writeFile(join(folder, "crl/seal.crl"), Buffer.from((await keys("crl")).split("-----")[2], "base64"));
  if (level === "B-T") {
    await copyFile(join(dir, "server/tsa.pem"), join(folder, "trust/tsa.pem"));
    await copyFile(join(dir, "tsa.crl"), join(folder, "crl/tsa.crl"));
  }
  return validate(pdf, folder, level, log);
}
