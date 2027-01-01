#!/usr/bin/env node
// Runs DocuSign's own example programs, unchanged, against signxline, cut off
// from the internet (Plan 1.8 spec, sections 3 to 5):
//
//   node run.mjs prepare [--lang <language>]
//   node run.mjs run [--lang <language>] [--scenario <number, settings, groups or smoke>] [--jobs <1 to 4>]
//   node run.mjs run --prod
//
// `prepare` needs the internet and gets no secret. `run` has both the other way
// round. The Makefile has a target for each. Works with Docker, and with Podman
// without root as `docker`, on Linux.
//
// Environment: SIGNXLINE_IMAGE, an image to test instead of the one built from
// this checkout, whatever program is in it; CONFORMANCE_CACHE, the folder for
// what `prepare` fetches (.cache here).
//
// A run leaves its report, with a log for each cell that ran, in `report` in the
// cache. The report keeps our own checks, `settings`, `groups` and `smoke`,
// apart from the examples. Only a full run of the pins can populate the release matrix.
// Exit status: 0 for success, 1 for failure, 2 if unable to start, 3 if incomplete.

import { generateKeyPairSync, randomBytes, randomUUID } from "node:crypto";
import { existsSync } from "node:fs";
import { chmod, copyFile, cp, mkdir, mkdtemp, readdir, readFile, rename, rm, writeFile } from "node:fs/promises";
import { constants, freemem, tmpdir } from "node:os";
import { basename, join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { addSettings } from "./lib/added.mjs";
import { configureIdentity, checkIdentity } from "./lib/identity.mjs";
import { connect } from "./lib/api.mjs";
import { listsOf, readCheckout, recipeOf } from "./lib/checkout.mjs";
import { docker, isMistake, isPodman, keepRunning, resume, run, stopAll } from "./lib/command.mjs";
import { driverOf, HOST } from "./lib/driver.mjs";
import { checkNetworks, HOSTS, LABEL, probe } from "./lib/network.mjs";
import { CLIENTS, LANGUAGES, parsePins } from "./lib/pins.mjs";
import { isSettled, kindOf, OWN, required, keySecrets, USES, SCENARIOS, verdicts, writeLog, writeReport } from "./lib/results.mjs";
import { checkSeal, orderOf, ownOf, prepareValidators, runOwn, runParts, suiteTests } from "./lib/sealed.mjs";
import { FaultyExample, NotOffered, RETURN, runScenario } from "./lib/scenarios.mjs";
import { hide, keep, secrets } from "./lib/secrets.mjs";
import { checkSource, fetchSource } from "./lib/source.mjs";

const here = fileURLToPath(new URL(".", import.meta.url));
const root = join(here, "../..");
const cache = process.env.CONFORMANCE_CACHE || join(here, ".cache");
const preparedFile = join(cache, "prepared.json");
const report = join(cache, "report");
const sourceOf = (language) => join(cache, "sources", language);
const allLanguages = [...LANGUAGES, ...CLIENTS];
const dockerfileOf = (language) => join(here, language, "Dockerfile");
// A language takes part once it has an image to run its examples in.
const hasRunner = (language) => existsSync(dockerfileOf(language));

// What the person must do before a run can start.
class CannotStart extends Error {}
// What a check found.
class Failed extends Error {}

const readPins = async () => parsePins(await readFile(join(here, "pins.toml"), "utf8"));

async function readPrepared() {
  try {
    return { runners: {}, ...JSON.parse(await readFile(preparedFile, "utf8")) };
  } catch {
    return { runners: {} };
  }
}

// The ID of an image on this machine, or null. A name can get another image
// at any time, by a second checkout for example; an ID can't.
async function imageId(name) {
  const args = ["image", "inspect", "-f", "{{.Id}}", name];
  const { status, stdout } = await engine(run("docker", args, { check: false, timeout: 300_000 }));
  return status === 0 ? stdout.toString().trim() : null;
}

// What the engine answers, or the reason why nothing can start.
async function engine(answer) {
  try {
    return await answer;
  } catch (error) {
    throw new CannotStart(`Docker, or Podman as \`docker\`, is needed: ${error.message}`);
  }
}

async function needDocker() {
  await engine(docker(["ps", "-q"], { timeout: 300_000 }));
  if (await engine(isPodman())) {
    // Podman refuses this command as root, and on another machine. `podman
    // info` says it too, but can take many seconds.
    const { status, stderr } = await engine(run("podman", ["unshare", "true"], { check: false, timeout: 300_000 }));
    if (status !== 0) {
      throw new CannotStart(
        "Podman without root is needed, on this machine, or Docker. " +
          "Podman as root can't cut the examples off from this machine's own services.\n" +
          `\`podman unshare\` says: ${stderr.trim()}`,
      );
    }
    return;
  }
  // An older one takes the setting that cuts a network off from this machine,
  // shows it, and ignores it.
  const version = await run("docker", ["version", "-f", "{{.Server.Version}}"], { check: false, timeout: 300_000 })
    .then(({ stdout }) => stdout.toString().trim(), () => "");
  if (!(Number(version.match(/^(\d+)\.\d/)?.[1]) >= 28)) {
    throw new CannotStart(`Docker 28 or later is needed. This one says: ${version || "nothing"}`);
  }
}

const programOf = ({ commit, changed }) => `commit ${commit}${changed ? " with uncommitted changes" : ""}`;

// --- Prepare

// Without a `context` the Dockerfile gets a folder with nothing but `files`.
async function build(name, { context, files = [], args = [] }) {
  const folder = await mkdtemp(join(tmpdir(), "signxline-conformance-"));
  try {
    const idFile = join(folder, "id");
    const own = join(folder, "context");
    await mkdir(own);
    for (const file of files) {
      await copyFile(file, join(own, basename(file)));
    }
    // Podman's own image format has no health check. Docker ignores this.
    const env = { ...process.env, BUILDAH_FORMAT: "docker" };
    await run("docker", ["build", "-t", name, "--iidfile", idFile, ...args, context ?? own], { env, timeout: 3_600_000 });
    return (await readFile(idFile, "utf8")).trim();
  } finally {
    await rm(folder, { recursive: true, force: true });
  }
}

const signerFolder = join(here, "signer");
async function signerRecipe() {
  const lock = join(signerFolder, "package-lock.json");
  if (!existsSync(lock)) throw new CannotStart("Run npm install --package-lock-only --ignore-scripts in tests/conformance/signer first.");
  return recipeOf(dockerfileOf("signer"), await readFile(lock, "utf8") + await readFile(join(signerFolder, "package.json"), "utf8"));
}

async function prepare(languages) {
  const fromSigner = await signerRecipe();
  const pins = await readPins();
  await needDocker();
  for (const language of languages) {
    if (CLIENTS.includes(language)) continue;
    const { repository, commit } = pins.sources[language];
    console.log(`${language}: ${repository} ${commit}: ${await fetchSource(sourceOf(language), repository, commit)}`);
  }
  const prepared = await readPrepared();
  if (process.env.SIGNXLINE_IMAGE) {
    console.log("server: SIGNXLINE_IMAGE is set, so no image is built");
  } else {
    console.log("server: building the image from this checkout, which can take a while");
    const checkout = await readCheckout(root);
    const server = await build("signxline-conformance-server", { context: root });
    if ((await readCheckout(root)).content !== checkout.content) {
      throw new Error("The checkout was changed while the image was built, so nobody knows what is in it. Start again.");
    }
    Object.assign(prepared, { server, checkout });
  }
  for (const [name, image] of Object.entries(pins.images)) {
    if (name === "zeroauthy" && !languages.includes("node")) continue;
    if (!(await imageId(image))) {
      console.log(`${name}: fetching the image`);
      // A registry fails now and then.
      for (const wait of [10_000, 30_000, undefined]) {
        try {
          await run("docker", ["pull", image], { timeout: 1_800_000 });
          break;
        } catch (error) {
          if (!wait) throw error;
          console.log(`${name}: ${error.message}. Trying again.`);
          await new Promise(resolve => setTimeout(resolve, wait));
        }
      }
    }
  }
  if (languages.some(language => LANGUAGES.includes(language))) await prepareValidators();
  const filesSigner = ["Dockerfile", "package.json", "package-lock.json"].map(name => join(signerFolder, name));
  prepared.signer = { image: await build("signxline-conformance-signer", { files: filesSigner }), from: fromSigner };
  for (const language of languages.filter(hasRunner)) {
    console.log(`${language}: building the image with its dependencies`);
    const from = await recipeOf(dockerfileOf(language), pins.sources[language]?.commit ?? pins.clients[language].sdk);
    const args = CLIENTS.includes(language)
      ? ["--build-arg", "SDK_VERSION=" + pins.clients[language].sdk.split(" ")[1]]
      : ["--build-context", `source=${sourceOf(language)}`];
    args.push("-f", dockerfileOf(language));
    const files = listsOf(dockerfileOf(language));
    prepared.runners[language] = { image: await build(`signxline-conformance-${language}`, { files, args }), from };
  }
  await mkdir(cache, { recursive: true });
  await writeFile(`${preparedFile}.${process.pid}`, JSON.stringify(prepared, null, 2));
  await rename(`${preparedFile}.${process.pid}`, preparedFile);
  console.log("Prepared.");
  return 0;
}

// --- Run

// The images by ID, once everything a run needs is there. This only looks at
// this machine, so it can't hang on a slow network.
async function findImages(languages, pins) {
  await needDocker();
  const prepared = await readPrepared();
  const missing = [];
  const find = async (what, name) => {
    const id = name && (await imageId(name));
    if (!id) {
      missing.push(`the image ${what}`);
    }
    return id;
  };
  const images = {
    server: await find("of signxline", process.env.SIGNXLINE_IMAGE || prepared.server),
    signer: await find("for signing", prepared.signer?.from === await signerRecipe() && prepared.signer.image),
    gotenberg: await find("of Gotenberg", pins.images.gotenberg),
    client: await find("for the harness's own requests", pins.images.node),
    runners: {},
  };
  for (const language of languages) {
    if (!CLIENTS.includes(language) && !existsSync(sourceOf(language))) {
      missing.push(`the source for ${language}`);
    }
    if (hasRunner(language)) {
      // One of another Dockerfile or commit is as good as none.
      const { image, from } = prepared.runners[language] ?? {};
      const current = from === (await recipeOf(dockerfileOf(language), pins.sources[language]?.commit ?? pins.clients[language].sdk));
      images.runners[language] = await find(`for ${language}`, current && image);
    }
  }
  const one = languages.length === 1 ? ` LANG=${languages[0]}` : "";
  const first = `Run this first:\n\n  make conformance-prepare${one}\n`;
  if (missing.length > 0) {
    throw new CannotStart(`Missing: ${missing.join(", ")}. ${first}`);
  }
  if (process.env.SIGNXLINE_IMAGE) {
    images.program = `SIGNXLINE_IMAGE=${process.env.SIGNXLINE_IMAGE}, which may be another program than this checkout`;
    return images;
  }
  // A result for an older image would say nothing about this checkout.
  const checkout = await readCheckout(root).catch((error) => {
    throw new CannotStart(`Can't tell which program this checkout holds: ${error.message}`);
  });
  if (prepared.checkout?.content !== checkout.content) {
    const why = prepared.checkout
      ? `The image of signxline was built from ${programOf(prepared.checkout)}, and this checkout holds another program.`
      : "Nothing says which program the image of signxline holds.";
    throw new CannotStart(
      `${why} ${first}\n` +
        `To test that image all the same, name it: SIGNXLINE_IMAGE=${images.server}`,
    );
  }
  images.program = `built from ${programOf(prepared.checkout)}`;
  return images;
}

// Stops the run if the folder, or a copy of it, isn't the pinned commit with
// nothing but `allowed` beside it.
async function needSource(language, { commit }, folder, allowed) {
  const source = sourceOf(language);
  const { ok, unexpected } = await checkSource(folder, commit, allowed, source);
  if (!ok) {
    const list = unexpected.slice(0, 20).join("\n  ");
    const more = unexpected.length > 20 ? `\n  and ${unexpected.length - 20} more` : "";
    throw new Failed(
      `${language}: the source in ${folder} is not commit ${commit}. Changed, added or missing:\n  ${list}${more}`,
    );
  }
}

const copyOf = (dir, language) => join(dir, "sources", language);

// Copies the source for this run and checks it, before and after, against the
// pinned commit. A runner starts only for a language that this returned. A copy,
// because a run adds its own settings, and because nobody else changes it
// afterwards.
async function checkedCopy(language, pin, dir) {
  const source = sourceOf(language);
  // Settings that lie there already are somebody's own.
  await needSource(language, pin, source, []);
  const copy = copyOf(dir, language);
  const filter = (path) => path !== join(source, ".git");
  await cp(source, copy, { recursive: true, verbatimSymlinks: true, filter });
  // The folder it was fetched into is for its owner only. In Docker the
  // examples run as somebody else, and root there has no special rights.
  await run("chmod", ["-R", "a+rX", copy]);
  await needSource(language, pin, copy, []);
  console.log(`${language}: the source is commit ${pin.commit}, unchanged`);
  return { language, commit: pin.commit, added: pin.added };
}

// Puts the run's own settings beside a checked copy, and checks it once more.
async function addOwn({ language, added }, pin, dir) {
  const copy = copyOf(dir, language);
  await addSettings(copy, added, join(dir, "trust"));
  await needSource(language, pin, copy, added);
}

// The run's own certificate, keys and accounts. `server` is for signxline alone,
// `trust` for the examples. The authority's key stays in the container that made
// it and is gone with it.
async function makeSecrets(project, image, dir, timestamp, prod, identity) {
  const server = join(dir, "server");
  const trust = join(dir, "trust");
  await mkdir(server);
  await mkdir(trust);
  const names = (identity ? [...HOSTS, "login.example.test"] : HOSTS).map((host) => `--name ${host}`).join(" ");
  const { stdout } = await run("docker", [
    "run", "--rm", "--pull", "never", "--name", `${project}-keys`, "--label", `${LABEL}=${project}`,
    "--network", "none", "--read-only", "--cap-drop", "ALL", "--security-opt", "no-new-privileges",
    "--tmpfs", "/tmp:mode=1777", "--entrypoint", "sh", image, "-ec",
    `signxline dev certs --out /tmp/keys ${names} >&2
    signxline keys generate-master > /tmp/keys/master_key
    tar -cf - -C /tmp/keys ca.crt tls.crt tls.key master_key`,
  ]);
  await run("tar", ["-xf", "-", "--no-same-owner", "-C", server], { input: stdout });
  await rename(join(server, "ca.crt"), join(trust, "ca.crt"));
  for (const file of ["tls.key", "master_key"]) {
    keep(...keySecrets(await readFile(join(server, file), "utf8")));
  }

  // In the form in which DocuSign gives out such keys, which all SDKs read.
  const app = generateKeyPairSync("rsa", {
    modulusLength: 2048,
    publicKeyEncoding: { type: "spki", format: "pem" },
    privateKeyEncoding: { type: "pkcs1", format: "pem" },
  });
  keep(...keySecrets(app.privateKey));
  const [account, user, key] = [randomUUID(), randomUUID(), randomUUID()];
  const observer = randomUUID();
  const viewer = randomUUID();
  const scopes = ["signature", "impersonation"];
  // JSON is YAML too.
  const seed = {
    accounts: [{ id: account, name: "Conformance" }],
    users: [{ id: user, ...HOST },
      { id: observer, email: "observer@example.test", name: "Other Admin" },
      { id: viewer, email: "viewer@example.test", name: "Group Member" }],
    memberships: [{ user, account, default: true, role: "admin" }, { user: observer, account, default: true, role: "admin" },
      { user: viewer, account, default: true, role: "viewer" }],
    integration_keys: [
      { id: key, account, name: "Conformance", scopes, redirect_uris: ["https://return.example.test/agent"], rsa_keys: [{ kid: randomUUID(), pem: app.publicKey }] },
    ],
    consents: [{ user, key, scopes }, { user: observer, key, scopes }, { user: viewer, key, scopes }],
  };
  let config = await readFile(join(here, "server.yaml"), "utf8");
  if (prod) config = config.replace("mode: dev", "mode: prod");
  if (timestamp) {
    await run("sh", [join(here, "lib/tsa.sh"), dir]);
    keep(...keySecrets(await readFile(join(dir, "tsa/key"), "utf8")));
    config += "  tsa_url: http://tsa:8080\n  tsa_ca_file: /run/conformance/tsa.pem\n";
  }
  if (identity) config += await configureIdentity(dir, seed, identity);
  await writeFile(join(server, "seed.json"), JSON.stringify(seed));
  await writeFile(join(server, "config.yaml"), config);
  await writeFile(join(trust, "app.key"), app.privateKey);
  await writeFile(join(trust, "app.json"), JSON.stringify({ account, user, observer, viewer, integrationKey: key }));
  // The containers' users are others than the one who runs this. The folder
  // above is closed to everybody else on this machine.
  for (const folder of [server, trust]) {
    await chmod(folder, 0o755);
    for (const file of await readdir(folder)) {
      await chmod(join(folder, file), 0o644);
    }
  }
}

// Podman's own service, for Compose, which can't use Podman without one.
async function podmanSocket(dir) {
  const socket = join(dir, "podman.sock");
  // Linux takes no longer path, and Podman wouldn't say so.
  if (Buffer.byteLength(socket) > 107) {
    throw new CannotStart(
      `The folder for temporary files, ${tmpdir()}, has too long a path for the socket of Podman's service: ` +
        "the whole path may have 107 bytes. Set TMPDIR to a shorter one.",
    );
  }
  const { stop, ended } = keepRunning("podman", ["system", "service", "--time", "0", `unix://${socket}`]);
  const deadline = Date.now() + 300_000;
  while (!existsSync(socket) && !ended() && !signalled && Date.now() < deadline) {
    await sleep(100);
  }
  if (!existsSync(socket)) {
    stop();
    throw new CannotStart("Podman's service (`podman system service`) has no socket");
  }
  return { host: `unix://${socket}`, stop };
}

function composeArgs(project, podman, profiles) {
  const files = ["compose.yaml", ...(podman ? ["compose.podman.yaml"] : [])];
  return [
    "compose", "--env-file", "/dev/null", "-p", project,
    ...files.flatMap((file) => ["-f", join(here, file)]),
    ...profiles.flatMap((profile) => ["--profile", profile]),
  ];
}

// What a run can leave on this machine, in the order in which it can be removed.
const KINDS = [
  { kind: "container", list: ["ps", "-a", "-q"], remove: ["rm", "-f", "-v"] },
  { kind: "network", list: ["network", "ls", "-q"], remove: ["network", "rm"] },
  { kind: "volume", list: ["volume", "ls", "-q"], remove: ["volume", "rm"] },
];

// Everything that has the run's name, whoever made it.
async function findLeft(project) {
  const left = [];
  for (const { kind, list, remove } of KINDS) {
    const ids = new Set();
    for (const label of [`com.docker.compose.project=${project}`, `${LABEL}=${project}`]) {
      const found = await docker([...list, "--filter", `label=${label}`]);
      found.split("\n").filter(Boolean).forEach((id) => ids.add(id));
    }
    if (ids.size > 0) {
      left.push({ kind, remove, ids: [...ids] });
    }
  }
  return left;
}

// Removes all of it. `docker compose down` isn't enough: a run can be stopped
// while Compose is still creating things.
async function sweep(project) {
  let why;
  for (let round = 0; round < 10; round++) {
    why = "";
    const left = await findLeft(project);
    if (left.length === 0) {
      return;
    }
    for (const { kind, remove, ids } of left) {
      if (kind === "container") {
        // At once. Podman would first wait for each to end by itself.
        await run("docker", ["kill", ...ids], { check: false });
      }
      const { status, stderr } = await run("docker", [...remove, ...ids], { check: false });
      if (status !== 0) {
        // What comes after the first is often only its consequence: a container
        // that stays keeps its networks and volumes.
        why ||= stderr.trim();
      }
    }
    await sleep(200);
  }
  if ((await findLeft(project)).length > 0) {
    throw new Error(why || "it is there again after each removal");
  }
}

// Stops the run if a container has a way out by its settings. `services` are
// those that must be running.
async function needClosedNetworks(project, services) {
  const networks = await checkNetworks(project);
  if (!networks.ok) {
    throw new Failed(`These containers have a network or a port that they must not have: ${networks.open.join(", ")}`);
  }
  if (networks.services.join() !== services.join()) {
    throw new Failed(`Not every container was checked: running are ${networks.services.join(", ")}`);
  }
}

// One required part of a cell. Only a fully checked envelope can feed
// another scenario.
async function runPart({ project, dir, language, app, api, prod, pin }, scenario, { part, level }, envelopes) {
  const returnUrl = prod ? "https://return.example.test/ds-return" : RETURN;
  const container = project + "-" + language + "-1";
  const entry = { part, level, tests: [], log: `logs/${scenario}-${language}-${part}${level ? "-" + level : ""}.txt` };
  const lines = [];
  const log = (line) => lines.push(line.trimEnd());
  if (scenario === 28) log("Example 43: web app not run.");
  const start = Date.now();
  const call = driverOf(container, scenario, { returnUrl, account: app.account, token: api.token, log });
  let result = "pass";
  let reason = "";
  try {
    const browser = async (action, input) => {
      const args = ["exec", "-i", `${project}-signer-1`, "node", "sign.mjs"];
      const { status, stdout } = await run("docker", args, {
        input: JSON.stringify({ action, ...input }), timeout: 300_000, check: false,
      });
      // Never include a browser diagnostic or a malformed response in the log.
      let answer;
      try {
        answer = JSON.parse(stdout.toString().trim().split("\n").at(-1));
      } catch {
        throw new Error(`no signer answer during ${action}`);
      }
      if (status !== 0) throw new Error(`${action}: ${answer.error ?? "signer failed"}`);
      return answer;
    };
    if (part === "suite") {
      const env = prod ? ["-e", "APP_URL=" + new URL(returnUrl).origin] : [];
      const args = ["exec", ...env, container, "suite", String(scenario)];
      const { stdout, status } = await run("docker", args, { check: false });
      entry.tests = suiteTests(stdout, status);
      log(entry.tests.join("\n"));
      if (JSON.stringify([...entry.tests].sort()) !== JSON.stringify([...pin.tests[scenario]].sort())) {
        throw new Error("suite didn't run exactly the pinned tests");
      }
    } else {
      const made = await runScenario(scenario, call, api, envelopes.get(USES[scenario]), browser, returnUrl, language);
      if (level) Object.assign(entry, await checkSeal(project, dir, api, made.envelopeId, level, log, browser));
      if (made) envelopes.set(scenario, made);
    }
    log("Every check passed.");
  } catch (error) {
    // None of these says anything about the example.
    if (signalled || crashed || isMistake(error)) {
      throw error;
    }
    if (error.verapdf) entry.verapdf = error.verapdf;
    result = error instanceof FaultyExample ? "faulty" : error instanceof NotOffered ? "not_offered" : "fail";
    reason = error.message;
    log(`${result === "fail" ? "FAILED" : result === "faulty" ? "FAULTY EXAMPLE" : "NOT OFFERED"}  ${reason}`);
  }
  Object.assign(entry, { result, seconds: (Date.now() - start) / 1000 });
  return { entry, reason, text: lines.join("\n") + "\n" };
}

// Writes the report and its logs, whole or not at all.
async function keepReport(found, cells) {
  const folder = await mkdtemp(join(cache, "report-"));
  try {
    for (const { entry, text } of cells.flatMap(item => item.logs)) {
      writeLog(folder, entry.log, text, secrets());
    }
    writeReport(folder, found, secrets());
    await rm(report, { recursive: true, force: true });
    await rename(folder, report);
  } finally {
    await rm(folder, { recursive: true, force: true });
  }
}

// Tells each result, and gives the exit status.
function tell(found, languages, program) {
  const shown = { pass: "pass", fail: "FAILED", not_run: "not run", faulty: "faulty example", not_offered: "not offered" };
  const all = verdicts(found, found.pins);
  for (const [i, { scenario, language, result, reason }] of all.entries()) {
    const more = result === "pass" ? "" : `: ${found.cells[i].reason || reason}`;
    console.log(hide(`${language} ${scenario} (${SCENARIOS[scenario - 1]}): ${shown[result]}${more}`));
  }
  for (const { check, language, result, reason } of found.own) {
    console.log(hide(`${language}, ${OWN[check].title}: ${shown[result]}${result === "pass" ? "" : `: ${reason}`}`));
  }
  console.log(`report: ${join(report, "report.json")}`);
  if ([...all, ...found.own].some(({ result }) => result === "fail")) {
    return 1;
  }
  if (all.every(isSettled) && found.own.every(({ result }) => result === "pass")) {
    console.log(`${all.filter(cell => cell.result === "pass").length} of ${all.length} cells passed (${found.kind}, ${found.mode}).`);
    return 0;
  }
  console.error(`Incomplete run for ${languages.join(", ")}. signxline: ${program}`);
  return 3;
}

async function runScenarios({ languages, scenario, jobs, prod }) {
  // First of all: no older one may pass for the report of this run.
  await rm(report, { recursive: true, force: true });
  if (process.platform !== "linux") {
    throw new CannotStart("A run needs Linux: it proves the isolation with an address of the containers' host.");
  }
  const kind = kindOf({ languages, scenario, named: process.env.SIGNXLINE_IMAGE });
  const content = kind === "full" ? (await readCheckout(root, true)).content : undefined;
  const pins = await readPins();
  const images = await findImages(languages, pins);
  const order = orderOf(scenario, prod);
  const cells = languages.filter(language => LANGUAGES.includes(language)).flatMap(language => order.map(number => ({
    cell: { language, scenario: number, result: "pass", reason: "", runs: [] }, logs: [],
  })));
  const ownChecks = languages.flatMap(language => ownOf(scenario, prod, language).map(check => ({
    cell: { check, language, result: "pass", reason: "", runs: [] }, logs: [],
  })));
  const sources = [];
  const queue = [...languages];
  const total = cells.reduce((sum, { cell }) => sum + required(cell.scenario).length, ownChecks.length);
  let finished = 0;
  function progress(name) {
    console.log(`[${++finished}/${total}] ${name}`);
  }
  async function worker() {
    while (queue.length && !signalled && !crashed) {
      const language = queue.shift();
      const own = cells.filter(item => item.cell.language === language);
      const signed = own.filter(({ cell }) => required(cell.scenario).some(run => run.level));
      // Separate projects give each language and level its own DNS aliases,
      // account, mail folder and keys. Keep only one level in memory at once.
      if (signed.length) await serverRun(language, images, pins, signed, [], prod, "B-B", progress);
      if (signalled || crashed) throw new Error("stopped");
      const checks = ownChecks.filter(item => item.cell.language === language);
      const source = await serverRun(language, images, pins, own, checks, prod, signed.length ? "B-T" : null, progress);
      if (source) sources.push(source);
    }
  }
  const ended = await Promise.allSettled(Array.from({ length: Math.min(jobs, languages.length) }, worker));
  const failed = ended.find(item => item.status === "rejected");
  if (failed) throw failed.reason;
  if (signalled || crashed) throw new Error("stopped");
  cells.sort((a, b) => languages.indexOf(a.cell.language) - languages.indexOf(b.cell.language) || a.cell.scenario - b.cell.scenario);
  sources.sort((a, b) => languages.indexOf(a.language) - languages.indexOf(b.language));
  const found = {
    pins, sources, image: images.server, mode: prod ? "prod" : "dev",
    kind, content, namedImage: process.env.SIGNXLINE_IMAGE || undefined,
    cells: cells.map(({ cell }) => cell),
    own: ownChecks.map(({ cell }) => cell),
  };
  if (content && (await readCheckout(root, true)).content !== content) {
    throw new Error("The checkout changed during this run. Run full conformance again.");
  }
  await keepReport(found, [...cells, ...ownChecks]);
  return tell(found, languages, images.program);
}

async function serverRun(language, images, pins, cells, checks, prod, level, progress, identity) {
  const timestamp = level === "B-T";
  const pin = pins.sources[language];
  const project = `signxline-conformance-${randomBytes(6).toString("hex")}`;
  // Only its owner can enter it.
  const dir = await mkdtemp(join(tmpdir(), `${project}-`));
  let service;
  try {
    console.log(`run ${project}, signxline ${images.server}, ${images.program}`);
    const source = pin && await checkedCopy(language, pin, dir);
    await makeSecrets(project, images.server, dir, timestamp, prod, identity);
    if (source) await addOwn(source, pin, dir);
    const runners = images.runners[language] ? [language] : [];
    const podman = await isPodman();
    const env = {
      ...process.env,
      RUN_DIR: dir,
      RUN_SERVER_IMAGE: images.server,
      RUN_GOTENBERG_IMAGE: images.gotenberg,
      RUN_SIGNER_IMAGE: images.signer,
      RUN_CLIENT_IMAGE: images.client,
    };
    for (const language of runners) {
      env[`RUN_${language.toUpperCase()}_IMAGE`] = images.runners[language];
    }
    if (podman) {
      service = await podmanSocket(dir);
      env.DOCKER_HOST = service.host;
    }
    const services = ["client", "gotenberg", "server", "signer", ...runners];
    if (timestamp) services.push("tsa");
    const profiles = [...runners];
    if (timestamp) profiles.push("timestamp");
    if (identity) {
      profiles.push("identity");
      services.push("identity");
      env.RUN_IDENTITY_IMAGE = images.identity;
      console.log("identity: starting signxline and zeroauthy with SQLite");
    }
    const up = ["up", "-d", "--wait", "--wait-timeout", "300", ...services.sort()];
    await run("docker", [...composeArgs(project, podman, profiles), ...up], { env, timeout: 300_000 });

    // From here on foreign code could run. Nothing does before both checks pass.
    await needClosedNetworks(project, services);
    const reach = await probe(project, images.server);
    if (!reach.ok) {
      throw new Failed(`These containers have a way out, or a wrong address for signxline: ${reach.open.join(", ")}`);
    }
    console.log(`isolation: checked for ${services.join(", ")}`);

    for (const language of runners) {
      // Compiles /source into /build, for the languages that need it.
      if (existsSync(join(here, language, "build.sh"))) {
        await run("docker", ["exec", `${project}-${language}-1`, "bash", "/harness/build.sh"], { timeout: 300_000 });
        console.log(`${language}: built`);
      }
    }

    await needClosedNetworks(project, services);
    const app = JSON.parse(await readFile(join(dir, "trust/app.json"), "utf8"));
    const privateKey = await readFile(join(dir, "trust/app.key"), "utf8");
    const connectApi = () => connect(`${project}-client-1`, app, privateKey);
    if (identity) {
      await checkIdentity(project, dir, app, identity, connectApi, () => needClosedNetworks(project, services));
      return source;
    }
    const api = await connectApi();
    const context = { project, dir, language, app, api, prod, pin };
    const perform = runners.length ? runPart.bind(null, context) : null;
    await runParts(cells, level, perform, progress);
    await runOwn(checks, perform, progress);

    // Once more, before any result is told: a container could have been given
    // another network in the meantime.
    await needClosedNetworks(project, services);
    if (crashed) {
      throw new Error("stopped");
    }
    return source;
  } finally {
    await cleanUp(project, dir, service);
  }
}

// --- Stopping

let signalled = null;
let crashed = false;
let cleaning = false;
let uncleaned = false;

const asMistake = (error) => hide(`FAILED  a mistake in the harness: ${error?.stack ?? error}`);

// Never throws, as that would hide why the run ended. It tells what it couldn't
// remove, and the run is then no success, whatever else it was.
async function cleanUp(project, dir, service) {
  if (signalled || crashed) cleaning = true;
  resume();
  const errors = [];
  await sweep(project).catch(() => {});
  // It may still have been busy with what it was asked before, so once more.
  service?.stop();
  await sweep(project).catch((error) => errors.push(error.message));
  const commands = [];
  let left = [];
  if (errors.length > 0) {
    try {
      left = await findLeft(project);
      commands.push(...left.map(({ remove, ids }) => ["docker", ...remove, ...ids].join(" ")));
    } catch {
      left = [{ kind: "perhaps containers, networks and volumes with the label", ids: [project] }];
      commands.push(`docker ps -a --filter label=com.docker.compose.project=${project}`);
    }
  }
  try {
    await rm(dir, { recursive: true, force: true });
  } catch (error) {
    errors.push(error.message);
    left.push({ kind: "the keys in", ids: [dir] });
    commands.push(`rm -rf '${dir}'`);
  }
  if (left.length > 0) {
    uncleaned = true;
    const what = left.map(({ kind, ids }) => `${kind} ${ids.join(" ")}`).join(", ");
    const how = commands.map((command) => `  ${command}\n`).join("");
    console.error(`CLEAN-UP FAILED  ${project} left behind: ${what}\n${errors.join("\n")}\nRemove it with:\n\n${how}`);
  }
}

for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) {
  process.on(signal, () => {
    if (!signalled && !cleaning) {
      signalled = signal;
      console.error("Stopping, and removing what this run made.");
      stopAll("stopped");
    }
  });
}
// A mistake in the harness. Node would end at once, print it as it is, and leave
// the containers and the keys.
for (const event of ["uncaughtException", "unhandledRejection"]) {
  process.on(event, (error) => {
    crashed = true;
    // For one that comes after everything else.
    process.exitCode = 1;
    console.error(asMistake(error));
    // The clean-up needs its own programs.
    if (!cleaning) {
      stopAll("stopped");
    }
  });
}
// If whoever reads the output has gone, the run still has to clean up.
for (const stream of [process.stdout, process.stderr]) {
  stream.on("error", () => {});
}

function parse(args) {
  const { values, positionals } = parseArgs({
    args,
    options: { jobs: { type: "string" }, prod: { type: "boolean" }, lang: { type: "string" }, scenario: { type: "string" } },
    allowPositionals: true,
  });
  const [command, ...rest] = positionals;
  if (command === "identity" && args.length === 1) return { command, languages: ["node"] };
  if (!["prepare", "run"].includes(command) || rest.length > 0 || (command === "prepare" && (values.scenario || values.prod || values.jobs))) {
    throw new Error("usage: node run.mjs identity OR prepare|run [--lang <language>] [--scenario <number>] [--jobs 1..4] [--prod]");
  }
  if (values.lang !== undefined && !allLanguages.includes(values.lang)) {
    throw new Error(`no such language: ${values.lang}. There are ${allLanguages.join(", ")}`);
  }
  if (values.scenario !== undefined && !SCENARIOS.some((_, i) => String(i + 1) === values.scenario) && !Object.hasOwn(OWN, values.scenario)) {
    throw new Error(`no such scenario: ${values.scenario}. They are numbered 1 to ${SCENARIOS.length}, and there is ${Object.keys(OWN).join(", ")}`);
  }
  if (values.prod && (values.lang || values.scenario)) throw new Error("--prod runs Node scenarios 1 to 8");
  if (values.jobs !== undefined && !/^[1-4]$/.test(values.jobs)) throw new Error("--jobs must be 1 to 4");
  const eligible = values.scenario ? OWN[values.scenario]?.languages ?? LANGUAGES : allLanguages;
  if (values.lang && !eligible.includes(values.lang)) throw new Error(values.lang + " has no " + values.scenario);
  const languages = values.prod ? ["node"] : values.lang ? [values.lang] : eligible;
  // Reserve space for four browsers, converters, JVMs and the host.
  const available = process.availableMemory?.() ?? freemem();
  const jobs = Number(values.jobs ?? (available >= 16 * 1024 ** 3 ? 4 : 1));
  return { command, languages, scenario: values.scenario, jobs, prod: values.prod };
}

// Files are for the containers' users too, whatever the umask is.
process.umask(0o022);
// Settings of the person's own Compose projects.
for (const name of Object.keys(process.env)) {
  if (name.startsWith("COMPOSE_")) {
    delete process.env[name];
  }
}

try {
  let what;
  try {
    what = parse(process.argv.slice(2));
  } catch (error) {
    throw new CannotStart(error.message);
  }
  if (what.command === "prepare") {
    process.exitCode = await prepare(what.languages);
  } else {
    // Podman would pass a proxy on to the containers, which must have none.
    for (const name of Object.keys(process.env)) {
      if (/^(https?|ftp|all|no)_proxy$/i.test(name)) {
        delete process.env[name];
      }
    }
    if (what.command === "identity") {
      const pins = await readPins();
      const images = await findImages(what.languages, pins);
      images.identity = await imageId(pins.images.zeroauthy);
      if (!images.identity) throw new CannotStart("Run make conformance-prepare LANG=node first");
      await serverRun("node", images, pins, [], [], false, null, null, {});
      console.log("identity: all checks passed");
    } else {
      process.exitCode = await runScenarios(what);
    }
  }
} catch (error) {
  if (!signalled && !crashed) {
    const text = hide(error instanceof Failed ? `FAILED  ${error.message}` : error.message);
    console.error(isMistake(error) ? asMistake(error) : text);
  }
  process.exitCode = error instanceof CannotStart ? 2 : 1;
}
if (signalled) {
  process.exitCode = 128 + constants.signals[signalled];
} else if (uncleaned || crashed) {
  process.exitCode = 1;
}
