// Run the real program in private copies. No fault injection in run.mjs.
// `node selftest.mjs` runs every case, `node selftest.mjs 5 7` only these.
import assert from "node:assert/strict";
import { cp, mkdir, mkdtemp, readFile, rm, symlink, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { run } from "./lib/command.mjs";

const here = import.meta.dirname;
const cache = resolve(process.env.CONFORMANCE_CACHE || join(here, ".cache"));

export function rejected(code, text, reason) {
  return code === 1 && !/CLEAN-UP FAILED|a mistake in the harness/.test(text) && reason.test(text);
}

// Use an actual second envelope, still waiting for its recipient.
const other = `
    const other = await api.post("/envelopes", {
      emailSubject: "Self-test", status: "sent", documents: [pdf("1", "Sample")],
      recipients: { signers: [{ ...signer, email: "other@example.test" }] },
    });
    if (!other.envelopeId || other.envelopeId === made.envelopeId) throw new Error("no other envelope");
`;

export const cases = [
  ["changed example", 3, /FAILED  node: the source .*Changed, added or missing:\s+test\/envelopeTests.js/,
    "run.mjs", "await needSource(language, pin, copy, []);",
    'await writeFile(join(copy, "test/envelopeTests.js"), "// changed\\n", { flag: "a" });\n  $&'],
  ["second network", 3, /FAILED  These containers have a network or a port .*?-node-1/,
    "compose.yaml", "    profiles: [node]", "    networks: [examples, outside]\n$&"],
  ["empty filter", 1, /node 1 .*FAILED: suite gave no readable results \(exit 0\)/,
    "node/suite.sh", "sendEnvelopeForEmbeddedSigning method should", "nothing-matches-this-filter"],
  ["local tests only", 1, /node 1 .*FAILED: suite didn't run exactly the pinned tests/,
    "node/suite.sh", "sendEnvelopeForEmbeddedSigning method should", "makeEnvelope"],
  ["wrong envelope", 5, /node 5 .*FAILED: the example: .*envelopeId.*and not .*envelopeId/,
    "lib/scenarios.mjs", "await CHECKS[number](", `if (number === 5) {
    ${other}
    const forward = call;
    call = async input => {
      const response = await forward(input);
      response.data.envelopeId = other.envelopeId;
      return response;
    };
  }
  $&`],
  ["early download", 8, /node 8 .*FAILED: envelope not completed\s/,
    "lib/scenarios.mjs", "if (number === 8) return download", `if (number === 8) {
    ${other}
    made = other;
  }
  $&`],
  ["changed byte", 1, /node 1 .*FAILED: combined file failed validation at B-B/,
    "lib/sealed.mjs", "return validate(pdf, folder, level, log);", `
  await validate(pdf, folder, level, log).catch(() => { throw new Error("original failed"); });
  const bytes = await (await import("node:fs/promises")).readFile(pdf);
  bytes[7] ^= 1;
  await writeFile(pdf, bytes);
  $&`],
  ["swapped seal", 1, /node 1 .*FAILED: wrong sealed envelope/,
    "run.mjs", "if (level) Object.assign(entry, await checkSeal", `if (level) {
        const other = await runScenario(scenario, call, api, undefined, browser, returnUrl);
        if (other.envelopeId === made.envelopeId) throw new Error("same envelope");
        await checkSeal(project, dir, api, other.envelopeId, level, log, browser);
        const file = api.file;
        api.file = path => file(path.endsWith("/combined?certificate=true")
          ? path.replace(made.envelopeId, other.envelopeId) : path);
      }
      $&`],
  ["wrong profile", 24, /node 24 .*FAILED: allowBulkSending/,
    "lib/scenarios.mjs", 'allowBulkSending: "true", allowEnvelopeSending:', 'allowBulkSending: "false", allowEnvelopeSending:'],
];

async function change(file, before, after) {
  const text = await readFile(file, "utf8");
  assert.equal(text.split(before).length, 2, file);
  await writeFile(file, text.replace(before, after));
}

export async function inject(copy, [, , , file, before, after]) {
  await change(join(copy, file), before, after);
  // Only the suite needs to run for either filter. Keep the normal
  // comparison with the pins, but don't start two browsers together.
  if (file === "node/suite.sh") {
    await change(join(copy, "lib/results.mjs"), 'level: null }, ...drivers]', 'level: null }]');
  }
  if (file === "compose.yaml") await change(join(copy, file), "\nnetworks:\n", "\nnetworks:\n  outside: {}\n");
}

async function exercise(index) {
  const [name, scenario, reason, file, , after] = cases[index];
  const prefix = `[${index + 1}/${cases.length}] ${name}`;
  console.log(prefix);
  const start = Date.now();
  const dir = await mkdtemp(join(here, "..", "conformance-selftest-"));
  try {
    const copy = join(dir, "conformance");
    await cp(here, copy, { recursive: true, filter: path => path !== cache && path !== join(here, ".cache") });
    await symlink(resolve(here, "../validators"), join(dir, "validators"));
    await symlink(join(cache, "sources"), join(dir, "sources"));
    await cp(join(cache, "prepared.json"), join(dir, "prepared.json"));
    await inject(copy, cases[index]);
    const { server } = JSON.parse(await readFile(join(dir, "prepared.json")));
    const image = process.env.SIGNXLINE_IMAGE || server;
    assert.ok(image, "prepare the Node runner and server first");
    const { status, stdout, stderr } = await run(process.execPath,
      [join(copy, "run.mjs"), "run", "--lang", "node", "--scenario", String(scenario)],
      { check: false, timeout: 3600000, env: { ...process.env, CONFORMANCE_CACHE: dir, SIGNXLINE_IMAGE: image } });
    const output = stdout + "\n" + stderr;
    assert.ok(rejected(status, output, reason), `expected ${reason}, exit ${status}\n${output}`);
    // The source and network guards run before a report exists.
    if (scenario !== 3) {
      const { cells } = JSON.parse(await readFile(join(dir, "report/report.json")));
      const cell = cells.find(c => c.scenario === scenario);
      assert.equal(cell.result, "fail");
      if (after === "makeEnvelope") {
        const names = cell.runs.find(r => r.part === "suite").tests;
        assert.ok(names.length && names.every(t => t.includes(after)));
      }
      if (file === "lib/sealed.mjs") {
        const log = await readFile(join(dir, "report", cell.runs.find(r => r.level === "B-B").log), "utf8");
        assert.match(log, /"verdict":\s*"fail".*"validator":\s*"(pyhanko|dss)"|"validator":\s*"(pyhanko|dss)".*"verdict":\s*"fail"/);
      }
    }
    console.log(prefix, "rejected as expected after", Math.round((Date.now() - start) / 1000), "s");
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}

if (import.meta.main) {
  await mkdir(cache, { recursive: true });
  const attempt = i => exercise(i).catch(error => {
    console.error(cases[i][0], error.message);
    process.exitCode = 1;
  });
  const named = process.argv.slice(2).map(Number);
  assert.ok(named.every(n => cases[n - 1]), "cases are numbered 1 to " + cases.length);
  const chosen = named.length ? named.map(n => n - 1) : cases.map((_, i) => i);
  // The first four don't sign. A browser each would be too much at once.
  await Promise.all(chosen.filter(i => i < 4).map(attempt));
  for (const i of chosen.filter(i => i >= 4)) await attempt(i);
}
