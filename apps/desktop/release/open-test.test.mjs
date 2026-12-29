import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";

import { deadBus, startBus, xdgFolders } from "./lib/app.mjs";
import { openAtStart, openRuns, openTest } from "./open-test.mjs";

const SCRIPT = fileURLToPath(new URL("open-test.mjs", import.meta.url));
// What the command gives the app.
const SAMPLE = fileURLToPath(new URL("sample.pdf", import.meta.url));
const IDENTIFIER = "io.github.occupysaas.signxline";
const CALLERS_BUS = "unix:path=/run/callers-bus";

// Longer than anything here takes on a slow computer. Only a broken test waits
// that long.
const LONG = 60_000;
const TIMES = { ready: LONG, after: 300, end: LONG, second: LONG, document: LONG };

// Only there, the test has a session bus. The made-up app of the tests with the command is
// a shell script that finds everything through it. On macOS there is only one start, which
// needs no other one to find.
const IS_LINUX = process.platform === "linux";
const onlyLinux = { skip: !IS_LINUX };
const onlyMacos = { skip: process.platform !== "darwin" };

// What is said if the app never logs `document ready`, with 300 ms for it.
const NOT_FROM_SECOND = `no "document ready" in 0.3 s for the second start's file`;
const NOT_AT_START = 'no "document ready" in 0.3 s for the file given at the start';

// A made-up app that does what the real one does. The first start leaves a file beside the
// socket of its bus, and the second one finds it there. Without a bus, that folder is the
// app's. `first` runs in the first start before it is ready, and `second` in the second one.
//
// A start that gets a file logs `document ready` if `showsDocument` is true, which can use
// `isFirst`. The second start writes that to the log of the first one, in its place and
// before anything else. So it is there in time, also if the first app ends at once.
function makeApp(t, { first = "", second = "process.exit(0);", showsDocument = "true" } = {}) {
  const dir = mkdtempSync(join(tmpdir(), "open-test-"));
  t.after(() => rmSync(dir, { recursive: true }));
  const app = {
    dir,
    logs: join(dir, "logs"),
    program: join(dir, "app.mjs"),
    starts: join(dir, "starts"),
    sample: join(dir, "a sample.pdf"),
  };
  writeFileSync(
    app.program,
    `
import { appendFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";

const { dir, starts } = ${JSON.stringify(app)};
const { DBUS_SESSION_BUS_ADDRESS: address, XDG_DATA_HOME: data, FAKE_LOGS } = process.env;
const socket = ${IS_LINUX} ? decodeURIComponent(address.replace("unix:path=", "")) : null;
const marker = join(socket === null ? dir : dirname(socket), "first");
const stay = () => setInterval(() => {}, 1000);
const countStarts = () => readFileSync(starts, "utf8").split("\\n").length - 1;

function isRunning(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

function exitWhen(condition) {
  setInterval(() => condition() && process.exit(0), 20);
}

function findLogs() {
  if (FAKE_LOGS !== undefined) {
    return FAKE_LOGS;
  }
  return process.platform === "darwin"
    ? join(process.env.HOME, "Library", "Logs", "${IDENTIFIER}")
    : join(data, "${IDENTIFIER}", "logs");
}

const args = process.argv.slice(2);
const isFirst = !existsSync(marker);
// Where the second start finds the path of the first one's log.
const logName = marker + "-log";
const log = isFirst ? join(findLogs(), "signxline.log") : readFileSync(logName, "utf8");
const write = (text) => {
  const start = "2026-12-03T12:00:00.000000Z  INFO signxline_desktop_lib::commands: ";
  appendFileSync(log, start + text + "\\n");
};
const showsDocument = args.length > 0 && (${showsDocument});
if (isFirst) {
  mkdirSync(dirname(log), { recursive: true });
  writeFileSync(logName, log);
  writeFileSync(marker, String(process.pid));
} else if (showsDocument) {
  write("document ready");
}
const hasBus = socket !== null && existsSync(socket);
const start = { pid: process.pid, isFirst, address, data, hasBus, args };
appendFileSync(starts, JSON.stringify(start) + "\\n");
if (isFirst) {
  ${first}
  write("page ready");
  if (showsDocument) {
    write("document ready");
  }
  stay();
} else {
  ${second}
}
`,
  );
  return app;
}

// What the starts have written down, in their order. The last line can be unfinished.
function readStarts(app) {
  if (!existsSync(app.starts)) {
    return [];
  }
  const lines = readFileSync(app.starts, "utf8").split("\n").slice(0, -1);
  return lines.map((line) => JSON.parse(line));
}

// The folder has characters that the address of the bus must escape.
function makeOwn(app, name = "own ü") {
  const own = join(app.dir, name);
  mkdirSync(own);
  return own;
}

// Makes the first run, or the one that `start` makes.
function open(
  app,
  { start = openTest, own = IS_LINUX ? makeOwn(app) : null, times = {}, ...options } = {},
) {
  return start({
    executable: process.execPath,
    args: [app.program],
    sample: app.sample,
    logs: app.logs,
    env: {
      ...process.env,
      ...(own === null ? {} : xdgFolders(own)),
      DBUS_SESSION_BUS_ADDRESS: CALLERS_BUS,
      FAKE_LOGS: app.logs,
    },
    own,
    times: { ...TIMES, ...times },
    ...options,
  });
}

async function waitFor(condition) {
  const limit = performance.now() + LONG;
  while (!condition()) {
    assert.ok(performance.now() < limit, `waited too long for ${condition}`);
    await sleep(20);
  }
}

function isRunning(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    assert.equal(error.code, "ESRCH");
    return false;
  }
}

// The numbers of the daemons whose configuration is somewhere in this folder.
function findDaemons(dir) {
  const isDaemon = (pid) => {
    try {
      return readFileSync(`/proc/${pid}/cmdline`, "utf8").includes(`--config-file=${dir}/`);
    } catch {
      // It has just ended.
      return false;
    }
  };
  return readdirSync("/proc").filter((name) => /^\d+$/.test(name) && isDaemon(name));
}

// Exactly these starts were made and are gone, and on Linux the bus too. For each start,
// `expected` says whether it is the first one of its run.
function assertAllGone(app, expected = [true, false]) {
  const starts = readStarts(app);
  assert.deepEqual(
    starts.map(({ isFirst }) => isFirst),
    expected,
  );
  assert.ok(!starts.some(({ pid }) => isRunning(pid)));
  if (IS_LINUX) {
    assert.deepEqual(findDaemons(app.dir), []);
  }
}

test("second_start_that_ends_passes", async (t) => {
  const app = makeApp(t);
  assert.deepEqual(await open(app), []);
  assertAllGone(app);
  if (IS_LINUX) {
    // The same bus, which was there, and other folders.
    const [first, second] = readStarts(app);
    assert.ok(first.hasBus && second.hasBus);
    assert.equal(first.address, second.address);
    assert.notEqual(first.address, CALLERS_BUS);
    assert.notEqual(first.data, second.data);
  }
});

test("second_start_that_stays_fails", async (t) => {
  const app = makeApp(t, { second: "stay();" });
  const problems = await open(app, { times: { second: 300 } });
  assert.deepEqual(problems, ["the second start didn't end in 0.3 s"]);
  // On a slow computer, the second start is ended before it has written anything down.
  assert.ok(!readStarts(app).some(({ pid }) => isRunning(pid)));
  if (IS_LINUX) {
    assert.deepEqual(findDaemons(app.dir), []);
  }
});

test("second_start_with_another_exit_code_fails", async (t) => {
  const app = makeApp(t, { second: "process.exit(3);" });
  assert.deepEqual(await open(app), ["the second start ended with exit code 3"]);
  assertAllGone(app);
});

test("first_app_that_ends_fails", async (t) => {
  // The second start goes on until the first app is gone. So that is always seen, however
  // slow the computer is.
  const app = makeApp(t, {
    first: "exitWhen(() => countStarts() === 2);",
    second: 'const pid = Number(readFileSync(marker, "utf8")); exitWhen(() => !isRunning(pid));',
  });
  assert.deepEqual(await open(app), [
    'the app ended by itself after "page ready", with exit code 0',
  ]);
  assertAllGone(app);
});

// The arguments of each start.
function readArgs(app) {
  return readStarts(app).map(({ args }) => args);
}

test("only_the_second_start_gets_the_sample", async (t) => {
  const app = makeApp(t);
  assert.deepEqual(await open(app), []);
  assertAllGone(app);
  assert.deepEqual(readArgs(app), [[], [app.sample]]);
});

test("only_start_gets_the_sample", async (t) => {
  const app = makeApp(t);
  assert.deepEqual(await open(app, { start: openAtStart }), []);
  assertAllGone(app, [true]);
  assert.deepEqual(readArgs(app), [[app.sample]]);
  if (IS_LINUX) {
    const [{ address, hasBus }] = readStarts(app);
    assert.ok(hasBus);
    assert.notEqual(address, CALLERS_BUS);
  }
});

test("missing_document_ready_fails", async (t) => {
  const times = { document: 300 };

  const twice = makeApp(t, { showsDocument: "false" });
  assert.deepEqual(await open(twice, { times }), [NOT_FROM_SECOND]);
  assertAllGone(twice);

  const once = makeApp(t, { showsDocument: "false" });
  assert.deepEqual(await open(once, { start: openAtStart, times }), [NOT_AT_START]);
  assertAllGone(once, [true]);
});

test("old_document_ready_does_not_count", async (t) => {
  const start = "2026-12-03T11:00:00.000000Z  INFO signxline_desktop_lib::commands: ";
  const old = `${start}page ready\n${start}document ready\n`;
  for (const [run, problem] of [
    [openTest, NOT_FROM_SECOND],
    [openAtStart, NOT_AT_START],
  ]) {
    const app = makeApp(t, { showsDocument: "false" });
    mkdirSync(app.logs);
    const log = join(app.logs, "signxline.log");
    writeFileSync(log, old);
    assert.deepEqual(await open(app, { start: run, times: { document: 300 } }), [problem]);
    // The app has written to the same file.
    assert.equal(readFileSync(log, "utf8").split(old).length, 2);
    assert.ok(readFileSync(log, "utf8").length > old.length);
  }
});

test("only_the_exact_line_means_document_ready", async (t) => {
  const app = makeApp(t, {
    first: 'write("page error: document ready"); write("document ready again");',
    showsDocument: "false",
  });
  const problems = await open(app, { start: openAtStart, times: { document: 300 } });
  assert.deepEqual(problems, [NOT_AT_START]);
});

test("failed_second_start_is_the_only_problem", async (t) => {
  // Nothing waits for `document ready` then, or it would be a second problem.
  const app = makeApp(t, { second: "process.exit(3);", showsDocument: "false" });
  assert.deepEqual(await open(app, { times: { document: 300 } }), [
    "the second start ended with exit code 3",
  ]);
  assertAllGone(app);
});

test("only_start_that_ends_fails", async (t) => {
  // It ends after it has logged both lines. The test is over then, and not after its time.
  const app = makeApp(t, { first: "exitWhen(() => true);" });
  assert.deepEqual(await open(app, { start: openAtStart, times: { after: LONG } }), [
    'the app ended by itself after "page ready", with exit code 0',
  ]);
  assertAllGone(app, [true]);
});

test("stopped_wait_for_the_document_is_no_problem_of_its_own", async (t) => {
  for (const [run, starts] of [
    [openTest, [true, false]],
    [openAtStart, [true]],
  ]) {
    const app = makeApp(t, { showsDocument: "false" });
    const stop = new AbortController();
    const opened = open(app, { start: run, stop: stop.signal });
    const log = join(app.logs, "signxline.log");
    const isReady = () => existsSync(log) && readFileSync(log, "utf8").endsWith("page ready\n");
    await waitFor(() => isReady() && readStarts(app).length === starts.length);
    // So that the wait has most likely begun. The result is the same if it hasn't.
    await sleep(500);
    stop.abort("a test");
    assert.deepEqual(await opened, ["stopped by a test"]);
    assertAllGone(app, starts);
  }
});

test("missing_daemon_fails", onlyLinux, async (t) => {
  const app = makeApp(t);
  const busProgram = join(app.dir, "missing");
  assert.deepEqual(await open(app, { busProgram }), [
    `${busProgram} is missing; install the package dbus`,
  ]);
  assert.deepEqual(readStarts(app), []);
});

test("daemon_that_ends_fails", onlyLinux, async (t) => {
  const app = makeApp(t);
  const busProgram = join(app.dir, "daemon");
  writeFileSync(busProgram, "#!/bin/sh\nexit 3\n");
  chmodSync(busProgram, 0o755);
  assert.deepEqual(await open(app, { busProgram }), [
    "the session bus ended by itself, with exit code 3",
  ]);
  assert.deepEqual(readStarts(app), []);
});

test("stopped_wait_for_the_daemon_ends_it", onlyLinux, async (t) => {
  // It never makes a socket.
  const app = makeApp(t);
  const pidFile = join(app.dir, "pid");
  const program = join(app.dir, "daemon");
  writeFileSync(program, `#!/bin/sh\necho $$ > "${pidFile}"\nexec sleep 1000\n`);
  chmodSync(program, 0o755);
  const stop = new AbortController();
  const started = startBus(makeOwn(app), { program, stop: stop.signal });
  const failed = assert.rejects(started, { message: "stopped by a test" });
  await waitFor(() => existsSync(pidFile) && readFileSync(pidFile, "utf8").endsWith("\n"));
  stop.abort("a test");
  await failed;
  assert.ok(!isRunning(Number(readFileSync(pidFile, "utf8"))));
});

test("path_that_is_too_long_for_a_socket_fails", onlyLinux, async (t) => {
  const app = makeApp(t);
  // Fewer characters than bytes.
  const own = makeOwn(app, "ü".repeat(60));
  const socket = join(own, "bus");
  const length = Buffer.byteLength(socket);
  assert.deepEqual(await open(app, { own }), [
    `the path of the bus has ${length} bytes, and a socket can have 107: ${socket}`,
  ]);
  assert.deepEqual(readStarts(app), []);
});

test("address_of_a_bus_is_escaped", onlyLinux, () => {
  const name = "DBUS_SESSION_BUS_ADDRESS";
  assert.deepEqual(deadBus("/a-Z_0.9*"), { [name]: "unix:path=/a-Z_0.9*/no-bus" });
  const escaped = "/%20%2c%3b%3d%25%26%3c%0a%c3%bc";
  assert.deepEqual(deadBus("/ ,;=%&<\nü"), { [name]: `unix:path=${escaped}/no-bus` });
});

// The command takes no arguments for the app, so this one adds its program to those that the
// command gives it.
function makeExecutable(app) {
  const file = join(app.dir, "signxline desktop");
  writeFileSync(file, `#!/bin/sh\nexec "${process.execPath}" "${app.program}" "$@"\n`);
  chmodSync(file, 0o755);
  return file;
}

// The environment of whoever runs the command, with a new folder for its temporary files.
function makeCaller(app) {
  const temporary = join(app.dir, "tmp");
  mkdirSync(temporary);
  return {
    ...process.env,
    ...xdgFolders(join(app.dir, "callers")),
    TMPDIR: temporary,
    DBUS_SESSION_BUS_ADDRESS: CALLERS_BUS,
  };
}

function run(env, ...args) {
  return spawnSync(process.execPath, [SCRIPT, ...args], { encoding: "utf8", env });
}

// Makes the runs of the command in this process, with 300 ms for `document ready`. They take
// their environment from the process, so it has this one meanwhile.
async function openRunsIn(env, app) {
  const before = { ...process.env };
  Object.assign(process.env, env);
  try {
    const times = { ...TIMES, document: 300 };
    return await openRuns({ executable: makeExecutable(app), times });
  } finally {
    for (const name of Object.keys(env)) {
      if (before[name] === undefined) {
        delete process.env[name];
      } else {
        process.env[name] = before[name];
      }
    }
  }
}

// What the command says itself. The daemon can write to stderr too.
function ownLines(stderr) {
  return stderr.split("\n").filter((line) => line !== "" && !line.startsWith("dbus-daemon["));
}

test("command_sets_the_exit_code", onlyLinux, (t) => {
  const good = makeApp(t);
  const env = makeCaller(good);
  const passed = run(env, makeExecutable(good));
  assert.deepEqual(ownLines(passed.stderr), []);
  assert.equal(
    passed.stdout,
    "open ok: the second start ended by itself, the first app went on and opened its file, " +
      "and a file given at the start was opened\n",
  );
  assert.equal(passed.status, 0);
  assertAllGone(good, [true, false, true]);
  assert.deepEqual(readArgs(good), [[], [SAMPLE], [SAMPLE]]);
  // The second run has a bus and folders of its own.
  const [first, second, only] = readStarts(good);
  assert.ok(only.hasBus);
  assert.notEqual(only.address, first.address);
  assert.equal(new Set([first.data, second.data, only.data]).size, 3);
  // Nothing of the caller's, and nothing is left.
  for (const { address, data } of readStarts(good)) {
    assert.ok(address.startsWith("unix:path=/") && address !== CALLERS_BUS, address);
    assert.ok(data.startsWith(join(env.TMPDIR, "open-test-")), data);
  }
  assert.deepEqual(readdirSync(env.TMPDIR), []);
  assert.ok(!existsSync(join(good.dir, "callers")));

  const bad = makeApp(t, { second: "process.exit(3);" });
  const badEnv = makeCaller(bad);
  const failed = run(badEnv, makeExecutable(bad));
  assert.deepEqual(ownLines(failed.stderr), ["the second start ended with exit code 3"]);
  assert.equal(failed.stdout, "");
  assert.equal(failed.status, 1);
  assertAllGone(bad);
  assert.deepEqual(readdirSync(badEnv.TMPDIR), []);
});

test("failed_first_run_is_the_last_one", onlyLinux, async (t) => {
  const app = makeApp(t, { showsDocument: "false" });
  assert.deepEqual(await openRunsIn(makeCaller(app), app), [NOT_FROM_SECOND]);
  assertAllGone(app);
});

test("failed_second_run_fails", onlyLinux, async (t) => {
  // The first run is fine.
  const app = makeApp(t, { showsDocument: "!isFirst" });
  assert.deepEqual(await openRunsIn(makeCaller(app), app), [NOT_AT_START]);
  assert.deepEqual(readArgs(app), [[], [SAMPLE], [SAMPLE]]);
  assert.ok(!readStarts(app).some(({ pid }) => isRunning(pid)));
  assert.deepEqual(findDaemons(app.dir), []);
});

test("command_on_macos_opens_the_sample", onlyMacos, async (t) => {
  // The log is in there, and not among the caller's.
  const makeHome = (app) => ({ ...makeCaller(app), HOME: join(app.dir, "home") });

  const good = makeApp(t);
  const passed = run(makeHome(good), makeExecutable(good));
  assert.equal(passed.stderr, "");
  assert.equal(passed.stdout, "open ok: a file given at the start was opened\n");
  assert.equal(passed.status, 0);
  assertAllGone(good, [true]);
  assert.deepEqual(readArgs(good), [[SAMPLE]]);

  const bad = makeApp(t, { showsDocument: "false" });
  assert.deepEqual(await openRunsIn(makeHome(bad), bad), [NOT_AT_START]);
  assertAllGone(bad, [true]);
  assert.deepEqual(readArgs(bad), [[SAMPLE]]);

  // The command itself, which waits for a minute.
  const silent = makeApp(t, { showsDocument: "false" });
  const failed = run(makeHome(silent), makeExecutable(silent));
  assert.equal(
    failed.stderr,
    'no "document ready" in 60 s for the file given at the start\n',
  );
  assert.equal(failed.stdout, "");
  assert.equal(failed.status, 1);
  assertAllGone(silent, [true]);
  assert.deepEqual(readArgs(silent), [[SAMPLE]]);
});

test("wrong_arguments_are_refused", () => {
  for (const args of [[], [""], ["a", "b"], ["--other"], ["--other", "a"]]) {
    const result = run(process.env, ...args);
    assert.equal(result.stderr, "usage: node release/open-test.mjs <executable>\n");
    assert.equal(result.stdout, "");
    assert.equal(result.status, 1);
  }
});

test("stopped_command_ends_everything", onlyLinux, async (t) => {
  for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) {
    const app = makeApp(t, { second: "stay();" });
    const env = makeCaller(app);
    const script = spawn(process.execPath, [SCRIPT, makeExecutable(app)], {
      env,
      stdio: ["ignore", "ignore", "pipe"],
    });
    // If the test fails before it does so itself.
    t.after(() => script.kill());
    const closed = once(script, "close");
    let stderr = "";
    script.stderr.setEncoding("utf8").on("data", (text) => {
      stderr += text;
    });

    await waitFor(() => readStarts(app).length === 2);
    assert.ok(readStarts(app).every(({ pid }) => isRunning(pid)));
    // So the search finds a daemon if there is one.
    assert.equal(findDaemons(app.dir).length, 1);
    script.kill(signal);
    assert.deepEqual(await closed, [1, null]);
    assert.deepEqual(ownLines(stderr), [`stopped by ${signal}`]);
    assertAllGone(app);
    assert.deepEqual(readdirSync(env.TMPDIR), []);
  }
});
