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
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";

import { logFolder, startTest } from "./start-test.mjs";

const SCRIPT = fileURLToPath(new URL("start-test.mjs", import.meta.url));
const IDENTIFIER = "io.github.occupysaas.signxline";
const READY = "page ready";

// Longer than anything here takes on a slow computer. Only a broken test waits
// that long.
const LONG = 60_000;

// The made-up app of the tests with the command is a shell script, and Windows has
// no signals.
const onWindows = { skip: process.platform === "win32" };

// Only there, the command gives the app folders of its own.
const IS_LINUX = process.platform === "linux";
const XDG_FOLDERS = ["XDG_CACHE_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"];

// A line as the app writes it. The made-up apps have this function too, so it can't
// use anything from outside.
function line(level, text, module = "signxline_desktop_lib::commands") {
  return `2026-12-03T12:00:00.000000Z ${level.padStart(5)} ${module}: ${text}\n`;
}

// What the script says about such a line.
function inLog(...args) {
  return `in the log: ${line(...args).trimEnd()}`;
}

// A made-up app that does what `body` says, with its files in a new folder.
function makeApp(t, body) {
  const dir = mkdtempSync(join(tmpdir(), "start-test-"));
  t.after(() => rmSync(dir, { recursive: true }));
  const home = join(dir, "home");
  const logs = logFolder(process.platform, { HOME: home, LOCALAPPDATA: home }, IDENTIFIER);
  const app = {
    dir,
    home,
    logs,
    log: join(logs, "signxline.log"),
    previous: join(logs, "signxline.log.1"),
    program: join(dir, "app.mjs"),
    // Where `startHelper` writes the numbers of the app and its helper.
    pids: join(dir, "pids.json"),
  };
  writeFileSync(
    app.program,
    `
import { spawn } from "node:child_process";
import { appendFileSync, mkdirSync, renameSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const { pids, ...app } = ${JSON.stringify(app)};
// Set by \`makeExecutable\`.
const logs = process.env.FAKE_LOGS ?? app.logs;
const log = join(logs, "signxline.log");
const previous = join(logs, "signxline.log.1");
${line}
const write = (...args) => appendFileSync(log, line(...args));
const stay = () => setInterval(() => {}, 1000);

// Calls \`then\` when the helper runs. A stubborn one ignores SIGTERM.
function startHelper(isStubborn, then) {
  const code =
    (isStubborn ? 'process.on("SIGTERM", () => {});' : "") +
    "setInterval(() => {}, 1000); process.send(0);";
  const stdio = ["ignore", "ignore", "ignore", "ipc"];
  const helper = spawn(process.execPath, ["-e", code], { stdio });
  helper.once("message", () => {
    // Renamed, so that the test never reads half a file.
    writeFileSync(pids + ".new", JSON.stringify([process.pid, helper.pid]));
    renameSync(pids + ".new", pids);
    then();
  });
}

mkdirSync(logs, { recursive: true });
${body}
`,
  );
  return app;
}

// The log of an earlier start.
function writeOld(app, text, file = app.log) {
  mkdirSync(app.logs, { recursive: true });
  writeFileSync(file, text);
}

function start(app, times = {}) {
  return startTest({
    executable: process.execPath,
    args: [app.program],
    logs: app.logs,
    times: { ready: LONG, after: 300, end: LONG, ...times },
  });
}

// The test is over before its time is, so it stopped early.
async function assertStopsEarly(app, problems) {
  const begin = performance.now();
  assert.deepEqual(await start(app, { after: LONG }), problems);
  assert.ok(performance.now() - begin < LONG);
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

function readPids(app) {
  const pids = JSON.parse(readFileSync(app.pids, "utf8"));
  assert.equal(pids.length, 2);
  return pids;
}

// On Linux, the app uses the folders that it gets, as the real one does. `mkdir` fails
// if one is already there, so the caller's own ones would be noticed.
const USE_XDG_FOLDERS = `
mkdir ${XDG_FOLDERS.map((name) => `"$${name}"`).join(" ")} || exit 1
FAKE_LOGS="$XDG_DATA_HOME/${IDENTIFIER}/logs"
export FAKE_LOGS
`;

// The command takes no arguments for the app, so this one starts it without any.
function makeExecutable(app) {
  const file = join(app.dir, "signxline desktop");
  const start = `exec "${process.execPath}" "${app.program}"\n`;
  writeFileSync(file, `#!/bin/sh\n${IS_LINUX ? USE_XDG_FOLDERS : ""}${start}`);
  chmodSync(file, 0o755);
  return file;
}

// The names of everything in a folder, with the texts of the files.
function readAll(dir) {
  return readdirSync(dir, { recursive: true })
    .sort()
    .map((name) => {
      const path = join(dir, name);
      return [name, statSync(path).isFile() ? readFileSync(path, "utf8") : null];
    });
}

// The environment of whoever runs the command, with files and an old log in each folder
// that the app could use. `assertUntouched` is for after the command.
function makeCaller(app) {
  const temporary = join(app.dir, "tmp");
  mkdirSync(temporary);
  const env = { ...process.env, HOME: app.home, TMPDIR: temporary };
  for (const name of XDG_FOLDERS) {
    env[name] = join(app.home, name);
    mkdirSync(env[name], { recursive: true });
    writeFileSync(join(env[name], "file"), name);
  }
  const old = line("ERROR", "old");
  writeOld(app, old);
  if (IS_LINUX) {
    const logs = logFolder("linux", env, IDENTIFIER);
    mkdirSync(logs, { recursive: true });
    writeFileSync(join(logs, "signxline.log"), old);
  }
  const before = readAll(app.home);
  return {
    env,
    assertUntouched() {
      assert.deepEqual(readdirSync(temporary), []);
      // Elsewhere the app writes to the caller's log.
      if (IS_LINUX) {
        assert.deepEqual(readAll(app.home), before);
      }
    },
  };
}

function run(env, ...args) {
  return spawnSync(process.execPath, [SCRIPT, ...args], { encoding: "utf8", env });
}

test("app_that_gets_ready_passes", async (t) => {
  const app = makeApp(t, `write("INFO", "started"); write("INFO", "page ready"); stay();`);
  assert.ok(!existsSync(app.logs));
  assert.deepEqual(await start(app), []);
  assert.ok(readFileSync(app.log, "utf8").endsWith(line("INFO", READY)));
});

test("old_lines_do_not_count", async (t) => {
  const old = line("ERROR", "old") + line("INFO", READY);

  const good = makeApp(t, `write("INFO", "page ready"); stay();`);
  writeOld(good, old);
  writeOld(good, old, good.previous);
  assert.deepEqual(await start(good), []);
  assert.equal(readFileSync(good.log, "utf8"), old + line("INFO", READY));
  assert.equal(readFileSync(good.previous, "utf8"), old);

  const bad = makeApp(t, `write("INFO", "new"); process.exit(3);`);
  writeOld(bad, old);
  assert.deepEqual(await start(bad), [
    'the app ended by itself before "page ready", with exit code 3',
  ]);
  assert.equal(readFileSync(bad.log, "utf8"), old + line("INFO", "new"));
});

test("app_that_never_gets_ready_fails", async (t) => {
  const app = makeApp(t, `write("INFO", "signxline 0.1.0 started"); stay();`);
  // So that there is a log, however slowly the app starts.
  writeOld(app, line("INFO", READY));
  assert.deepEqual(await start(app, { ready: 300 }), ['no "page ready" in 0.3 s']);
});

test("missing_log_fails", async (t) => {
  const app = makeApp(t, "stay();");
  assert.deepEqual(await start(app, { ready: 300 }), [
    'no "page ready" in 0.3 s',
    `${app.log}: there is no log file`,
  ]);
});

test("app_that_ends_too_early_fails", async (t) => {
  const before = makeApp(t, `write("INFO", "started"); process.exit(3);`);
  await assertStopsEarly(before, ['the app ended by itself before "page ready", with exit code 3']);

  const after = makeApp(t, `write("INFO", "page ready"); process.exit(0);`);
  await assertStopsEarly(after, ['the app ended by itself after "page ready", with exit code 0']);
});

test("app_that_ends_with_a_signal_fails", onWindows, async (t) => {
  const app = makeApp(t, `write("INFO", "page ready"); process.kill(process.pid, "SIGKILL");`);
  await assertStopsEarly(app, ['the app ended by itself after "page ready", with signal SIGKILL']);
});

test("error_before_ready_fails", async (t) => {
  const page = makeApp(t, `write("ERROR", "page error: page ready"); stay();`);
  await assertStopsEarly(page, [inLog("ERROR", "page error: page ready")]);

  const other = makeApp(t, `write("ERROR", "x", "other::module"); stay();`);
  await assertStopsEarly(other, [inLog("ERROR", "x", "other::module")]);
});

test("error_just_after_ready_fails", async (t) => {
  const app = makeApp(
    t,
    `write("INFO", "page ready"); setTimeout(() => write("ERROR", "page error: x"), 500); stay();`,
  );
  await assertStopsEarly(app, [inLog("ERROR", "page error: x")]);
});

test("only_the_exact_line_means_ready", async (t) => {
  const app = makeApp(
    t,
    `
write("INFO", "page error: page ready");
write("INFO", "page ready again");
write("INFO", " page ready");
write("WARN", "page ready");
write("INFO", "page ready", "other::module");
write("INFO", "page ready", "signxline_desktop_library");
write("INFO", "x " + line("INFO", "page ready").trimEnd());
process.exit(3);
`,
  );
  assert.deepEqual(await start(app), [
    'the app ended by itself before "page ready", with exit code 3',
  ]);
});

test("level_is_read_from_its_place", async (t) => {
  const app = makeApp(
    t,
    `
write("INFO", "ERROR");
write("WARN", " ERROR signxline_desktop_lib: x");
write("INFO", "x " + line("ERROR", "x").trimEnd());
write("INFO", "page ready");
stay();
`,
  );
  assert.deepEqual(await start(app), []);
});

test("unfinished_line_counts_only_at_the_end", async (t) => {
  // It looks like the right line until the rest comes.
  const half = makeApp(
    t,
    `
appendFileSync(log, line("INFO", "page ready").trimEnd());
setTimeout(() => {
  appendFileSync(log, " soon\\n");
  process.exit(3);
}, 500);
`,
  );
  assert.deepEqual(await start(half), [
    'the app ended by itself before "page ready", with exit code 3',
  ]);

  const last = makeApp(
    t,
    `appendFileSync(log, line("INFO", "page ready") + line("ERROR", "x").trimEnd()); stay();`,
  );
  assert.deepEqual(await start(last), [inLog("ERROR", "x")]);
});

test("rotated_log_is_read_whole", async (t) => {
  // The new file gets larger than the old one was, so the size alone wouldn't show
  // the rotation.
  const rotate = `
write("INFO", "before the rotation");
renameSync(log, previous);
write("INFO", "page ready");
write("INFO", "x".repeat(10000));
`;
  const old = line("ERROR", "old") + line("INFO", READY);

  const good = makeApp(t, `${rotate} stay();`);
  writeOld(good, old);
  writeOld(good, line("ERROR", "older"), good.previous);
  assert.deepEqual(await start(good), []);
  assert.equal(readFileSync(good.previous, "utf8"), old + line("INFO", "before the rotation"));

  // Written after the renaming, so that it can only be found in the renamed file.
  const bad = makeApp(
    t,
    `
renameSync(log, previous);
appendFileSync(previous, line("ERROR", "in the old file"));
write("INFO", "page ready");
stay();
`,
  );
  writeOld(bad, old);
  assert.deepEqual(await start(bad), [inLog("ERROR", "in the old file")]);

  const badAfter = makeApp(t, `${rotate} write("ERROR", "in the new file"); stay();`);
  writeOld(badAfter, old);
  assert.deepEqual(await start(badAfter), [inLog("ERROR", "in the new file")]);
});

test("lost_lines_fail", async (t) => {
  const app = makeApp(t, `writeFileSync(log, ""); write("INFO", "page ready"); stay();`);
  writeOld(app, line("INFO", "old").repeat(10));
  await assertStopsEarly(app, [
    `${app.log}: lines are lost: it was emptied, removed or rotated more than once`,
  ]);
});

test("helpers_are_gone_afterwards", async (t) => {
  const app = makeApp(t, `startHelper(true, () => write("INFO", "page ready")); stay();`);
  assert.deepEqual(await start(app, { end: 300 }), []);
  for (const pid of readPids(app)) {
    await waitFor(() => !isRunning(pid));
  }
});

test("helpers_of_an_app_that_ended_are_gone_afterwards", onWindows, async (t) => {
  const app = makeApp(t, `write("INFO", "started"); startHelper(false, () => process.exit(3));`);
  assert.deepEqual(await start(app), [
    'the app ended by itself before "page ready", with exit code 3',
  ]);
  for (const pid of readPids(app)) {
    await waitFor(() => !isRunning(pid));
  }
});

test("app_that_can_not_be_started_fails", async (t) => {
  const app = makeApp(t, "stay();");
  const missing = join(app.dir, "missing");
  // The second one isn't a program, and the third one isn't even a possible path.
  for (const executable of [missing, app.program, join(app.program, "x")]) {
    const problems = await startTest({ executable, logs: app.logs });
    assert.equal(problems.length, 1);
    assert.ok(problems[0].startsWith("the app can't be started: spawn "), problems[0]);
  }
  assert.ok(!existsSync(app.logs));
});

test("log_folder_of_each_platform", () => {
  const home = { HOME: "/home/a b" };
  const standard = `/home/a b/.local/share/${IDENTIFIER}/logs`;
  for (const [platform, env, expected] of [
    ["linux", home, standard],
    ["linux", { ...home, XDG_DATA_HOME: "/data" }, `/data/${IDENTIFIER}/logs`],
    ["linux", { XDG_DATA_HOME: "/data" }, `/data/${IDENTIFIER}/logs`],
    ["linux", { ...home, XDG_DATA_HOME: "" }, standard],
    ["linux", { ...home, XDG_DATA_HOME: "data" }, standard],
    ["linux", { ...home, XDG_DATA_HOME: "./data" }, standard],
    ["darwin", { ...home, XDG_DATA_HOME: "/data" }, `/home/a b/Library/Logs/${IDENTIFIER}`],
    [
      "win32",
      { ...home, LOCALAPPDATA: "C:\\Users\\a b\\AppData\\Local" },
      `C:\\Users\\a b\\AppData\\Local\\${IDENTIFIER}\\logs`,
    ],
  ]) {
    assert.equal(logFolder(platform, env, IDENTIFIER), expected);
  }

  for (const [platform, env, message] of [
    ["linux", {}, "HOME is not set"],
    ["linux", { HOME: "", XDG_DATA_HOME: "data" }, "HOME is not set"],
    ["darwin", {}, "HOME is not set"],
    ["win32", home, "LOCALAPPDATA is not set"],
    ["freebsd", home, "the app isn't made for freebsd"],
  ]) {
    assert.throws(() => logFolder(platform, env, IDENTIFIER), { message });
  }
});

test("command_sets_the_exit_code", onWindows, (t) => {
  const good = makeApp(
    t,
    `console.log("to stdout"); console.error("to stderr"); write("INFO", "page ready"); stay();`,
  );
  const caller = makeCaller(good);
  const passed = run(caller.env, makeExecutable(good));
  assert.equal(passed.stdout, "start ok: the page is ready, and there is no error in the log\n");
  // Only shown, not judged.
  assert.deepEqual(passed.stderr.split("\n").sort(), ["", "to stderr", "to stdout"]);
  assert.equal(passed.status, 0);
  caller.assertUntouched();

  // One line each, without what could change a terminal.
  const bad = makeApp(
    t,
    `appendFileSync(log, line("ERROR", "a\\u001b[31m") + line("ERROR", "b")); stay();`,
  );
  const { env, assertUntouched } = makeCaller(bad);
  const failed = run(env, makeExecutable(bad));
  assert.equal(failed.stderr, `${inLog("ERROR", "a [31m")}\n${inLog("ERROR", "b")}\n`);
  assert.equal(failed.stdout, "");
  assert.equal(failed.status, 1);
  assertUntouched();

  const file = join(bad.dir, "missing");
  const notStarted = `the app can't be started: spawn ${file} ENOENT\n`;
  const missing = run(env, file);
  assert.equal(missing.stderr, notStarted);
  assert.equal(missing.stdout, "");
  assert.equal(missing.status, 1);
  assertUntouched();

  // On Linux, the log isn't in there, so the command gets as far as with it.
  const homeless = run({ ...env, HOME: "" }, file);
  assert.equal(homeless.stderr, IS_LINUX ? notStarted : "log folder: HOME is not set\n");
  assert.equal(homeless.stdout, "");
  assert.equal(homeless.status, 1);
  assertUntouched();
});

test("app_gets_the_address_of_no_bus", { skip: !IS_LINUX }, (t) => {
  const app = makeApp(
    t,
    `
import { existsSync } from "node:fs";
const address = process.env.DBUS_SESSION_BUS_ADDRESS;
const socket = decodeURIComponent(address.replace("unix:path=", ""));
const bus = { address, socket, isThere: existsSync(socket) };
writeFileSync(join(app.dir, "bus.json"), JSON.stringify(bus));
write("INFO", "page ready");
stay();
`,
  );
  const { env, assertUntouched } = makeCaller(app);
  const DBUS_SESSION_BUS_ADDRESS = "unix:path=/run/callers-bus";
  const result = run({ ...env, DBUS_SESSION_BUS_ADDRESS }, makeExecutable(app));
  assert.equal(result.stderr, "");
  assert.equal(result.status, 0);
  const bus = JSON.parse(readFileSync(join(app.dir, "bus.json"), "utf8"));
  assert.ok(bus.address.startsWith("unix:path=/"), bus.address);
  // In the folder that the command has made.
  assert.ok(bus.socket.startsWith(join(env.TMPDIR, "start-test-")), bus.socket);
  assert.equal(bus.isThere, false);
  assertUntouched();
});

test("only_new_lines_are_given_to_what_comes_after_ready", async (t) => {
  // The last line isn't finished.
  const app = makeApp(
    t,
    `
write("INFO", "new");
appendFileSync(log, line("INFO", "page ready") + line("INFO", "half").trimEnd());
stay();
`,
  );
  writeOld(app, line("INFO", "old") + line("INFO", READY));
  const { signal: stop } = new AbortController();
  const calls = [];
  const problems = await startTest({
    executable: process.execPath,
    args: [app.program],
    logs: app.logs,
    times: { ready: LONG, after: 300, end: LONG },
    stop,
    async whenReady(given) {
      calls.push({ stop: given.stop, lines: given.readLines() });
      return ["a problem"];
    },
  });
  assert.deepEqual(problems, ["a problem"]);
  assert.equal(calls.length, 1);
  assert.equal(calls[0].stop, stop);
  assert.equal(`${calls[0].lines.join("\n")}\n`, line("INFO", "new") + line("INFO", READY));
});

test("command_without_a_temporary_folder_fails", { skip: !IS_LINUX }, (t) => {
  const app = makeApp(t, `write("INFO", "page ready"); stay();`);
  const { env, assertUntouched } = makeCaller(app);
  const TMPDIR = join(app.dir, "missing");
  // This app could be started, and then it would use the caller's folders.
  const result = run({ ...env, TMPDIR }, makeExecutable(app));
  assert.ok(result.stderr.startsWith("temporary folder: ENOENT: "), result.stderr);
  assert.equal(result.stderr.trimEnd().split("\n").length, 1, result.stderr);
  assert.equal(result.stdout, "");
  assert.equal(result.status, 1);
  assert.ok(!existsSync(TMPDIR));
  assertUntouched();
});

test("wrong_arguments_are_refused", () => {
  for (const args of [[], [""], ["a", "b"], ["--other"], ["--other", "a"]]) {
    const result = run(process.env, ...args);
    assert.equal(result.stderr, "usage: node release/start-test.mjs <executable>\n");
    assert.equal(result.stdout, "");
    assert.equal(result.status, 1);
  }
});

test("stopped_command_ends_the_app", onWindows, async (t) => {
  for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) {
    const app = makeApp(t, `write("INFO", "started"); startHelper(false, () => {}); stay();`);
    const { env, assertUntouched } = makeCaller(app);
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

    await waitFor(() => existsSync(app.pids));
    const pids = readPids(app);
    assert.ok(pids.every(isRunning));
    script.kill(signal);
    assert.deepEqual(await closed, [1, null]);
    assert.equal(stderr, `stopped by ${signal}\n`);
    for (const pid of pids) {
      await waitFor(() => !isRunning(pid));
    }
    assertUntouched();
  }
});
