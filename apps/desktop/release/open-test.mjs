// Starts the built app twice and checks that there is only one of it.
//
//   node release/open-test.mjs <executable>
//
// Starts the app as `start-test.mjs` does. Once that has logged `page ready`, it starts the
// same program again. The second start must end by itself within 60 s, with exit code 0, and
// the first app must go on for 5 s more. Exit code 0, or 1 with one line per problem. What
// the two print goes to stderr and isn't judged.
//
// - Linux: both starts get a session bus of this test's own, so a signxline that is running
//   already has nothing to do with them. It needs /usr/bin/dbus-daemon. Each start has new
//   folders of its own. The second one ends only once the first has its arguments.
// - Windows: signxline must not be running, because it would take both starts. The second
//   start ends in the same way if its arguments didn't arrive.
// - macOS: the system itself keeps to one app, so there is nothing to test yet.

import { mkdirSync } from "node:fs";
import { join } from "node:path";

import { end, endBus, launch, startBus, stopOnSignals, waitFor, xdgFolders } from "./lib/app.mjs";
import { isMain, readOptions, report } from "./lib/cli.mjs";
import { prepareStart, startTest, TIMES as START_TIMES } from "./start-test.mjs";

// In milliseconds. `second` is the most until the second start has ended.
const TIMES = { ...START_TIMES, second: 60_000 };

// Starts the program again and waits for its end. Returns the problems.
async function startAgain({ executable, args, env, times, stop }) {
  let second;
  try {
    second = await launch(executable, args, { env });
  } catch (error) {
    return [`the app can't be started again: ${error.message}`];
  }
  await waitFor(() => second.ended !== null || stop?.aborted, times.second);
  // Before `end`, which ends it.
  const { ended } = second;
  const problems = [];
  if (ended === null) {
    // `startTest` says that the test was stopped.
    if (!stop?.aborted) {
      problems.push(`the second start didn't end in ${times.second / 1000} s`);
    }
  } else if (ended !== "exit code 0") {
    problems.push(`the second start ended with ${ended}`);
  }
  if (!(await end(second, times.end))) {
    problems.push("the second start or a program that it started can't be ended");
  }
  return problems;
}

// Starts the app twice, and ends everything in any case. `own` is a folder for the bus and
// for the second start, or null where there is no bus. `busProgram` is only for the tests,
// and the rest is as in `startTest`. Returns the problems, none if all is fine.
export async function openTest({
  executable,
  args = [],
  logs,
  env,
  own,
  times = TIMES,
  stop,
  busProgram,
}) {
  const run = (first, second) =>
    startTest({
      executable,
      args,
      logs,
      env: first,
      times,
      stop,
      whenReady: () => startAgain({ executable, args, env: second, times, stop }),
    });
  if (own === null) {
    return run(env, env);
  }

  const folder = join(own, "second");
  let bus;
  try {
    mkdirSync(folder);
    bus = await startBus(own, { program: busProgram, stop });
  } catch (error) {
    return [error.message];
  }
  const problems = [];
  try {
    const first = { ...env, ...bus.env };
    problems.push(...(await run(first, { ...first, ...xdgFolders(folder) })));
  } finally {
    if (!(await endBus(bus.daemon))) {
      problems.push("the session bus can't be ended");
    }
  }
  return problems;
}

async function main(args) {
  const files = readOptions(args, [], true)?.files ?? [];
  if (files.length !== 1 || files[0] === "") {
    console.error("usage: node release/open-test.mjs <executable>");
    return 1;
  }
  if (process.platform === "darwin") {
    console.log("open: there is nothing to test on macOS yet");
    return 0;
  }
  // First, so that a signal never leaves the folder or the bus behind.
  const stop = stopOnSignals();
  const problems = [];
  const start = prepareStart(problems, "open-test");
  if (start === undefined) {
    return report(problems);
  }

  problems.push(...(await openTest({ executable: files[0], ...start, stop })));
  if (problems.length === 0) {
    console.log("open ok: the second start ended by itself, and the first app went on");
  }
  return report(problems);
}

if (isMain(import.meta.url)) {
  process.exitCode = await main(process.argv.slice(2));
}
