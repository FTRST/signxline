// Checks that the built app opens a file that it is started with, and that there is only one
// of it.
//
//   node release/open-test.mjs <executable>
//
// Makes two runs, each with a new app that is started as `start-test.mjs` does. They are two
// because the app logs `document ready` only once per start. If the first run fails, there is
// no second one. The file is `sample.pdf` beside this script.
//
// 1. Not on macOS, where the system itself keeps to one app. The app is started without a
//    file. Once it has logged `page ready`, the same program is started again, with the file.
//    The second start must end by itself within 60 s, with exit code 0. Then the first app
//    must log `document ready` within 60 s, and go on for 5 s more.
// 2. The app is started once, with the file. After `page ready` it must log `document ready`
//    within 60 s, and go on for 5 s more.
//
// Exit code 0, or 1 with one line per problem. What the app prints goes to stderr and isn't
// judged.
//
// - Linux: each run gets a session bus of its own, so a signxline that is running already has
//   nothing to do with it. It needs /usr/bin/dbus-daemon. Each start has new folders of its
//   own. The second start ends only once the first app has its arguments.
// - Windows: signxline must not be running, because it would take the starts. The second
//   start ends in the same way if its arguments didn't arrive, and then `document ready` is
//   missing.
// - macOS: signxline must not be running, because it writes to the same log.

import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import {
  end,
  endBus,
  launch,
  startBus,
  stopOnSignals,
  TIME,
  waitFor,
  xdgFolders,
} from "./lib/app.mjs";
import { isMain, readOptions, report } from "./lib/cli.mjs";
import { prepareStart, startTest, TIMES as START_TIMES } from "./start-test.mjs";

// In milliseconds. `second` is the most until the second start has ended, and `document` the
// most until `document ready`, from when the test begins to wait for it.
const TIMES = { ...START_TIMES, second: 60_000, document: 60_000 };

const SAMPLE = fileURLToPath(new URL("sample.pdf", import.meta.url));

const DOCUMENT_LINE = new RegExp(`${TIME}  INFO signxline_desktop_lib(::\\w+)*: document ready$`);

const HAS_FIRST_RUN = process.platform !== "darwin";

// Waits until the app has logged that it shows a document. `which` says in the problem which
// file that is. Returns the problems.
async function waitForDocument({ readLines, times, stop, which }) {
  const isReady = () => readLines().some((line) => DOCUMENT_LINE.test(line));
  // `startTest` says that the test was stopped.
  if (await waitFor(() => isReady() || stop?.aborted, times.document)) {
    return [];
  }
  return [`no "document ready" in ${times.document / 1000} s for ${which}`];
}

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

// Calls `run` with the environment for the app, and returns its problems. Meanwhile there is
// a session bus in the folder `own`, which is ended in any case. `own` is null where there is
// no bus.
async function withBus({ own, env, busProgram, stop }, run) {
  if (own === null) {
    return run(env);
  }
  let bus;
  try {
    bus = await startBus(own, { program: busProgram, stop });
  } catch (error) {
    return [error.message];
  }
  const problems = [];
  try {
    problems.push(...(await run({ ...env, ...bus.env })));
  } catch (error) {
    problems.push(error.message);
  }
  if (!(await endBus(bus.daemon))) {
    problems.push("the session bus can't be ended");
  }
  return problems;
}

// The first run: starts the app, and then again with the path `sample` as its last argument.
// Ends everything in any case. `own` is a folder for the bus and for the second start, or
// null where there is no bus. `busProgram` is only for the tests, and the rest is as in
// `startTest`. Returns the problems, none if all is fine.
export function openTest({
  executable,
  args = [],
  sample,
  logs,
  env,
  own,
  times = TIMES,
  stop,
  busProgram,
}) {
  return withBus({ own, env, busProgram, stop }, (first) => {
    let second = first;
    if (own !== null) {
      const folder = join(own, "second");
      mkdirSync(folder);
      second = { ...first, ...xdgFolders(folder) };
    }
    const whenReady = async ({ readLines }) => {
      const again = { executable, args: [...args, sample], env: second, times, stop };
      const problems = await startAgain(again);
      if (problems.length > 0) {
        return problems;
      }
      return waitForDocument({ readLines, times, stop, which: "the second start's file" });
    };
    return startTest({ executable, args, logs, env: first, times, stop, whenReady });
  });
}

// The second run: starts the app once, with the path `sample` as its last argument. The rest
// is as in `openTest`.
export function openAtStart({
  executable,
  args = [],
  sample,
  logs,
  env,
  own,
  times = TIMES,
  stop,
  busProgram,
}) {
  return withBus({ own, env, busProgram, stop }, (only) =>
    startTest({
      executable,
      args: [...args, sample],
      logs,
      env: only,
      times,
      stop,
      whenReady: ({ readLines }) =>
        waitForDocument({ readLines, times, stop, which: "the file given at the start" }),
    }),
  );
}

// Makes the runs that this system has, until one fails. Returns its problems.
export async function openRuns({ executable, times = TIMES, stop }) {
  for (const run of HAS_FIRST_RUN ? [openTest, openAtStart] : [openAtStart]) {
    const problems = [];
    const start = prepareStart(problems, "open-test");
    if (start !== undefined) {
      problems.push(...(await run({ executable, sample: SAMPLE, ...start, times, stop })));
    }
    if (problems.length > 0) {
      return problems;
    }
  }
  return [];
}

async function main(args) {
  const files = readOptions(args, [], true)?.files ?? [];
  if (files.length !== 1 || files[0] === "") {
    console.error("usage: node release/open-test.mjs <executable>");
    return 1;
  }
  // First, so that a signal never leaves a folder or a bus behind.
  const stop = stopOnSignals();
  const problems = await openRuns({ executable: files[0], stop });
  if (problems.length === 0) {
    const first =
      "the second start ended by itself, the first app went on and opened its file, and ";
    console.log(`open ok: ${HAS_FIRST_RUN ? first : ""}a file given at the start was opened`);
  }
  return report(problems);
}

if (isMain(import.meta.url)) {
  process.exitCode = await main(process.argv.slice(2));
}
