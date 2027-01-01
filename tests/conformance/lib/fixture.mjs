// What the tests of the harness have in common.

import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { generateKeyPairSync } from "node:crypto";
import {
  chmodSync, cpSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, dirname, join } from "node:path";
import { rootCertificates } from "node:tls";
import { fileURLToPath } from "node:url";
import { addSettings } from "./added.mjs";
import { readCheckout, recipeOf } from "./checkout.mjs";
import { parsePins } from "./pins.mjs";
import { fetchSource } from "./source.mjs";

const harness = fileURLToPath(new URL("..", import.meta.url));

// Node (MIT) on Debian stands in for the image of a language.
export const RUNNER = "docker.io/library/node:26-slim@sha256:0266f6c9d930c7e62881a56f737231ea23fc02b0e96703da0784a09032f71389";

export const docker = (...args) => execFileSync("docker", args, { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim();

// The image of signxline that `make conformance` would test.
export function signxlineImage() {
  const cache = process.env.CONFORMANCE_CACHE || join(harness, ".cache");
  const image = process.env.SIGNXLINE_IMAGE
    || (existsSync(join(cache, "prepared.json")) && JSON.parse(readFileSync(join(cache, "prepared.json"), "utf8")).server);
  assert.ok(image, "these tests need an image of signxline: run `make conformance-prepare` first, or set SIGNXLINE_IMAGE");
  return image;
}

export function runnerImage() {
  try {
    docker("image", "inspect", RUNNER);
  } catch {
    // A registry fails now and then. That says nothing about the harness.
    for (const wait of ["10", "30", undefined]) {
      try {
        docker("pull", "-q", RUNNER);
        break;
      } catch (error) {
        if (!wait) throw error;
        execFileSync("sleep", [wait]);
      }
    }
  }
  return RUNNER;
}

export function folder(t) {
  const dir = mkdtempSync(join(tmpdir(), "conformance-test-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

// The image that was prepared for a language, after the options of `docker run`
// for a container of it, which has no network here.
async function runnerOf(t, language) {
  const cache = process.env.CONFORMANCE_CACHE || join(harness, ".cache");
  const prepared = join(cache, "prepared.json");
  const image = existsSync(prepared) && JSON.parse(readFileSync(prepared, "utf8")).runners?.[language]?.image;
  assert.ok(image, `this test needs the image for ${language}: run \`make conformance-prepare LANG=${language}\` first`);
  const trust = folder(t);
  const { privateKey } = generateKeyPairSync("rsa", {
    modulusLength: 2048,
    publicKeyEncoding: { type: "spki", format: "pem" },
    privateKeyEncoding: { type: "pkcs1", format: "pem" },
  });
  writeFileSync(join(trust, "app.key"), privateKey);
  writeFileSync(join(trust, "app.json"), JSON.stringify({ user: "user", integrationKey: "key" }));
  // Any will do.
  writeFileSync(join(trust, "ca.crt"), `${rootCertificates[0]}\n`);
  const { added } = parsePins(readFileSync(join(harness, "pins.toml"), "utf8")).sources[language];
  let source = join(cache, "sources", language);
  if (added.length > 0) {
    const copy = folder(t);
    cpSync(source, copy, { recursive: true, verbatimSymlinks: true });
    await addSettings(copy, added, trust);
    source = copy;
  }
  const mounts = { [source]: "/source", [join(harness, language)]: "/harness", [trust]: "/trust" };
  const args = Object.entries(mounts).flatMap(([from, to]) => ["-v", `${from}:${to}:ro`]);
  return [["--pull", "never", "--network", "none", "--security-opt", "label=disable", ...args], image];
}

// The status of a command of `docker`, and its lines on stdout.
function linesOf(args) {
  const text = (stdout) => stdout.trim().split("\n");
  try {
    return { status: 0, lines: text(execFileSync("docker", args, { encoding: "utf8", stdio: "pipe" })) };
  } catch (error) {
    return { status: error.status, lines: text(error.stdout) };
  }
}

// The same for one command in the image of a language. `options` are more for
// `docker run`.
export async function inRunner(t, language, command, options = []) {
  const [args, image] = await runnerOf(t, language);
  return linesOf(["run", "--rm", ...options, ...args, image, ...command]);
}

// Starts a container of a language for several commands, and compiles the
// examples in it as a run does. Gives the function that runs a command there;
// its `options` are more for `docker exec`.
export async function builtRunner(t, language) {
  const [args, image] = await runnerOf(t, language);
  // It ends by itself if the tests are killed.
  const id = docker("run", "-d", "--rm", "--init", "-v", "/build", ...args, "--entrypoint", "sleep", image, "1800");
  t.after(() => docker("rm", "-f", "-v", id));
  docker("exec", id, "bash", "/harness/build.sh");
  return (command, options = []) => linesOf(["exec", ...options, id, ...command]);
}

// Puts a `docker` in front of the real one, and gives the PATH for it. The
// script finds the real one in $REAL.
export function dockerInFront(dir, script) {
  const real = execFileSync("sh", ["-c", "command -v docker"], { encoding: "utf8" }).trim();
  const bin = join(dir, "bin");
  mkdirSync(bin);
  writeFileSync(join(bin, "docker"), `#!/bin/bash\nREAL='${real}'\n${script}\n`);
  chmodSync(join(bin, "docker"), 0o755);
  return `${bin}${delimiter}${process.env.PATH}`;
}

const git = (dir, ...args) =>
  execFileSync("git", ["-C", dir, "-c", "user.name=Test", "-c", "user.email=test@example.test", ...args], {
    encoding: "utf8",
  }).trim();

export function commitAll(dir) {
  git(dir, "add", "-A");
  git(dir, "commit", "-q", "--no-gpg-sign", "-m", "test");
  return git(dir, "rev-parse", "HEAD");
}

// A checkout of signxline, as far as the harness looks at it. Gives its commit.
export function checkout(root) {
  mkdirSync(join(root, "crates/one"), { recursive: true });
  cpSync(join(harness, "../../.dockerignore"), join(root, ".dockerignore"));
  writeFileSync(join(root, ".gitignore"), "*.log\n");
  writeFileSync(join(root, "Dockerfile"), "FROM scratch\n");
  writeFileSync(join(root, "crates/one/lib.rs"), "");
  git(root, "init", "-q");
  return commitAll(root);
}

// A copy of the harness with one language, whose repository holds one file.
// `build` is what its build.sh does, and `files` what else the repository holds.
// Nothing of it is in the working copy.
export async function harnessWith(t, language, build, files = {}) {
  const dir = folder(t);
  const root = join(dir, "checkout");
  const copy = join(root, "tests/conformance");
  // These tests never produce a sealed file. Prepare must not build images.
  mkdirSync(join(root, "tests/validators"), { recursive: true });
  writeFileSync(join(root, "tests/validators/image.sh"), "#!/bin/sh\nexit 0\n", { mode: 0o755 });
  mkdirSync(join(copy, language), { recursive: true });
  for (const name of ["run.mjs", "lib", "compose.yaml", "compose.podman.yaml", "server.yaml", "pins.toml"]) {
    cpSync(join(harness, name), join(copy, name), { recursive: true });
  }
  // No browser in these isolation tests. A failed invocation must fail its cell.
  mkdirSync(join(copy, "signer"));
  writeFileSync(join(copy, "signer/Dockerfile"), `FROM ${RUNNER}\n`);
  for (const file of ["package.json", "package-lock.json"]) writeFileSync(join(copy, "signer", file), "{}");
  writeFileSync(join(copy, "signer/sign.mjs"), "process.exit(1)");
  writeFileSync(join(copy, language, "Dockerfile"), `FROM ${RUNNER}\n`);
  writeFileSync(join(copy, language, "build.sh"), `set -eu\n${build}\n`);

  const repository = join(dir, "repository");
  mkdirSync(repository);
  for (const [path, text] of Object.entries({ Example: "unchanged\n", ...files })) {
    mkdirSync(dirname(join(repository, path)), { recursive: true });
    writeFileSync(join(repository, path), text);
  }
  git(repository, "init", "-q");
  const commit = commitAll(repository);
  const pins = readFileSync(join(copy, "pins.toml"), "utf8");
  const pinned = new RegExp(`(\\[${language}\\]\\n.*\\ncommit = ")[0-9a-f]{40}`);
  assert.match(pins, pinned);
  writeFileSync(join(copy, "pins.toml"), pins.replace(pinned, `$1${commit}`));

  const cache = join(dir, "cache");
  const source = join(cache, "sources", language);
  await fetchSource(source, repository, commit);
  checkout(root);
  const prepared = {
    server: signxlineImage(),
    signer: { image: runnerImage(), from: await recipeOf(join(copy, "signer/Dockerfile"), "{}{}") },
    checkout: await readCheckout(root),
    runners: { [language]: { image: runnerImage(), from: await recipeOf(join(copy, language, "Dockerfile"), commit) } },
  };
  writeFileSync(join(cache, "prepared.json"), JSON.stringify(prepared));

  const temporary = join(dir, "tmp");
  mkdirSync(temporary);
  return { dir, root, copy, cache, source, temporary, language };
}

// Starts a run, or another command. `ended` gives its status and output, `until` waits for a text in it.
// Scenario 13 runs without a browser. `null` asks for all of them.
export function start({ copy, cache, temporary, language }, env = {}, command = "run", scenario = "13") {
  const args = [command, "--lang", language, ...(command === "run" && scenario ? ["--scenario", scenario] : [])];
  const child = spawn(process.execPath, [join(copy, "run.mjs"), ...args], {
    env: { ...process.env, SIGNXLINE_IMAGE: "", CONFORMANCE_CACHE: cache, TMPDIR: temporary, ...env },
    stdio: ["ignore", "pipe", "pipe"],
  });
  const result = { out: "" };
  const waiting = [];
  const look = () => waiting.forEach((check) => check());
  for (const stream of [child.stdout, child.stderr]) {
    stream.on("data", (data) => {
      result.out += data;
      look();
    });
  }
  const ended = new Promise((resolve) => {
    child.on("close", (status) => {
      result.status = status;
      look();
      resolve(result);
    });
  });
  const until = (text) =>
    new Promise((resolve, reject) => {
      const check = () => {
        if (result.out.includes(text)) {
          resolve();
        } else if (result.status !== undefined) {
          reject(new Error(`the run ended without "${text}": ${result.out}`));
        }
      };
      waiting.push(check);
      check();
    });
  return { child, ended, until, project: () => result.out.match(/^run (\S+),/m)?.[1] };
}

// Everything on this machine that has the run's name.
export function leftovers(project, temporary) {
  assert.match(project, /^signxline-conformance-[0-9a-f]{12}$/);
  const found = readdirSync(temporary).filter((name) => name.startsWith(project));
  for (const label of [`com.docker.compose.project=${project}`, `org.signxline.conformance=${project}`]) {
    for (const list of [["ps", "-a"], ["network", "ls"], ["volume", "ls"]]) {
      found.push(...docker(...list, "-q", "--filter", `label=${label}`).split("\n").filter(Boolean));
    }
  }
  return found;
}

// Removes what a test left behind on purpose.
export function removeAll(project) {
  const kinds = [
    [["ps", "-a"], ["rm", "-f", "-v"]],
    [["network", "ls"], ["network", "rm"]],
    [["volume", "ls"], ["volume", "rm"]],
  ];
  for (const [list, remove] of kinds) {
    for (const label of [`com.docker.compose.project=${project}`, `org.signxline.conformance=${project}`]) {
      const ids = docker(...list, "-q", "--filter", `label=${label}`).split("\n").filter(Boolean);
      if (ids.length > 0) {
        docker(...remove, ...ids);
      }
    }
  }
}
