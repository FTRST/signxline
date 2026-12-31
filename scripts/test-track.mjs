// Runs one track of the tests: a part that CI gives a job of its own, so that no job takes
// 15 minutes. CI reads the list from here, once per database.
//
//   node scripts/test-track.mjs --list      the tracks and what they run
//   node scripts/test-track.mjs --json      their names, for a workflow's matrix
//   node scripts/test-track.mjs api         run one; what follows goes to `cargo test`
//
// A failing test file doesn't stop those after it. Nothing is left out: a test file that no
// track names belongs to its crate's track, and a crate that no track names to `rest`. A
// name that doesn't exist is an error.

import { spawnSync } from "node:child_process";
import { pathToFileURL } from "node:url";

// A track is crates as a whole, or some test files of one crate.
export const TRACKS = {
  "server-render": { crate: "signxline", files: ["render_worker", "render_pool", "render_parity"] },
  server: { crates: ["signxline"] },
  "api-complete": { crate: "signxline-api", files: ["complete", "pages", "prepare", "prepare_completion"] },
  // Needs the page, which CI builds for this one alone.
  console: { crate: "signxline-api", files: ["console"] },
  "api-envelopes": { crate: "signxline-api", files: [
    "bulk_send", "documents", "drafts", "envelopes", "recipients", "responsive", "route_commit",
    "signing_groups", "tabs", "templates",
  ] },
  api: { crates: ["signxline-api"] },
  "signing-finish": { crate: "signxline-signing", files: [
    "access", "conditional_route", "content", "expiry_gate", "finish", "hold",
  ] },
  signing: { crates: ["signxline-signing"] },
  store: { crates: ["signxline-store", "signxline-oauth"] },
  rest: { crates: [] },
};

/** The `cargo test` commands of each track, as lists of arguments. `packages` maps a crate to its test files. */
export function commands(packages, tracks = TRACKS) {
  const owned = new Map();
  const own = (what, track) => {
    if (owned.has(what)) throw new Error(`${what} is in ${owned.get(what)} and ${track}`);
    owned.set(what, track);
  };
  const tests = (crate) => packages[crate] ?? fail(`there is no crate ${crate}`);
  for (const [name, { crate, files, crates }] of Object.entries(tracks)) {
    for (const file of files ?? []) {
      if (!tests(crate).includes(file)) fail(`${crate} has no test file ${file}`);
      own(`${crate}/${file}`, name);
    }
    for (const whole of crates ?? []) own(whole, tests(whole) && name);
  }
  for (const { crate } of Object.values(tracks)) {
    if (crate && !owned.has(crate)) fail(`no track runs the other tests of ${crate}`);
  }
  const wholes = Object.values(tracks).flatMap(({ crates }) => crates ?? []);
  const result = {};
  for (const [name, { crate, files, crates }] of Object.entries(tracks)) {
    if (files) {
      result[name] = [["-p", crate, ...files.flatMap((file) => ["--test", file])]];
    } else if (!crates.length) {
      result[name] = [["--workspace", ...wholes.flatMap((whole) => ["--exclude", whole])]];
    } else {
      result[name] = [];
      const undivided = [];
      for (const whole of crates) {
        const left = tests(whole).filter((file) => !owned.has(`${whole}/${file}`));
        if (left.length === tests(whole).length) {
          undivided.push("-p", whole);
          continue;
        }
        // Naming test files leaves out all else, so that is named too. `--doc` goes alone.
        result[name].push(["-p", whole, "--lib", "--bins", "--examples", ...left.flatMap((file) => ["--test", file])]);
        result[name].push(["-p", whole, "--doc"]);
      }
      if (undivided.length) result[name].push(undivided);
    }
  }
  return result;
}

function fail(message) {
  throw new Error(message);
}

function packages() {
  const { stdout, status } = spawnSync("cargo", ["metadata", "--no-deps", "--format-version", "1"], {
    encoding: "utf8", maxBuffer: 1 << 28, stdio: ["ignore", "pipe", "inherit"],
  });
  if (status !== 0) fail("cargo metadata failed");
  return Object.fromEntries(JSON.parse(stdout).packages.map((pkg) =>
    [pkg.name, pkg.targets.filter((target) => target.kind.includes("test")).map((target) => target.name)]));
}

function main([track, ...more]) {
  if (track === "--json") return console.log(JSON.stringify(Object.keys(TRACKS)));
  const all = commands(packages());
  if (track === "--list") {
    for (const [name, runs] of Object.entries(all)) {
      for (const args of runs) console.log(`${name}: cargo test ${args.join(" ")}`);
    }
    return;
  }
  if (!all[track]) fail(`no track ${track}: ${Object.keys(all).join(", ")}`);
  let failed = false;
  for (const args of all[track]) {
    console.log(`cargo test ${[...args, ...more].join(" ")}`);
    failed = spawnSync("cargo", ["test", "--no-fail-fast", ...args, ...more], { stdio: "inherit" }).status !== 0 || failed;
  }
  if (failed) process.exitCode = 1;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    console.error(`test-track: ${error.message}`);
    process.exitCode = 2;
  }
}
