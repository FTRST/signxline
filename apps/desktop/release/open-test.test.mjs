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
import { openTest } from "./open-test.mjs";

const SCRIPT = fileURLToPath(new URL("open-test.mjs", import.meta.url));
const IDENTIFIER = "io.github.occupysaas.signxline";
const CALLERS_BUS = "unix:path=/run/callers-bus";

// Longer than anything here takes on a slow computer. Only a broken test waits
// that long.
const LONG = 60_000;

// Only there, the test has a session bus. The made-up app of the tests with the command is
// a shell script that finds everything through it. On macOS the command starts nothing.
const IS_LINUX = process.platform === "linux";
const onlyLinux = { skip: !IS_LINUX };

// A made-up app that does what the real one does. The first start leaves a file beside the
// socket of its bus, and the second one finds it there. Without a bus, that folder is the
// app's. `first` runs in the first start before it is ready, and `second` in the second one.
function makeApp(t, { first = "", second = "process.exit(0);" } = {}) {
  const dir = mkdtempSync(join(tmpdir(), "open-test-"));
  t.after(() => rmSync(dir, { recursive: true }));
  const app = {
    dir,
    logs: join(dir, "logs"),
    program: join(dir, "app.mjs"),
    starts: join(dir, "starts"),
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

const isFirst = !existsSync(marker);
if (isFirst) {
  writeFileSync(marker, String(process.pid));
}
const hasBus = socket !== null && existsSync(socket);
const start = { pid: process.pid, isFirst, address, data, hasBus };
appendFileSync(starts, JSON.stringify(start) + "\\n");
if (isFirst) {
  ${first}
  const logs = FAKE_LOGS ?? join(data, "${IDENTIFIER}", "logs");
  mkdirSync(logs, { recursive: true });
  const text = "2026-12-03T12:00:00.000000Z  INFO signxline_desktop_lib::commands: page ready\\n";
  appendFileSync(join(logs, "signxline.log"), text);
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

function open(app, { own = IS_LINUX ? makeOwn(app) : null, times = {}, ...options } = {}) {
  return openTest({
    executable: process.execPath,
    args: [app.program],
    logs: app.logs,
    env: {
      ...process.env,
      ...(own === null ? {} : xdgFolders(own)),
      DBUS_SESSION_BUS_ADDRESS: CALLERS_BUS,
      FAKE_LOGS: app.logs,
    },
    own,
    times: { ready: LONG, after: 300, end: LONG, second: LONG, ...times },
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

// Both starts were made and are gone, and on Linux the bus too.
function assertAllGone(app) {
  const starts = readStarts(app);
  assert.deepEqual(
    starts.map(({ isFirst }) => isFirst),
    [true, false],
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

// The command takes no arguments for the app, so this one starts it without any.
function makeExecutable(app) {
  const file = join(app.dir, "signxline desktop");
  writeFileSync(file, `#!/bin/sh\nexec "${process.execPath}" "${app.program}"\n`);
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
    "open ok: the second start ended by itself, and the first app went on\n",
  );
  assert.equal(passed.status, 0);
  assertAllGone(good);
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

test("command_does_nothing_on_macos_yet", { skip: process.platform !== "darwin" }, () => {
  const result = run(process.env, "missing");
  assert.equal(result.stderr, "");
  assert.equal(result.stdout, "open: there is nothing to test on macOS yet\n");
  assert.equal(result.status, 0);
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
