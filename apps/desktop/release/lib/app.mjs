// Starts and ends the app, for the tests of the built app, and a session bus for it.

import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import { writeFileSync } from "node:fs";
import { connect } from "node:net";
import { join, resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

// The same name is in `log.rs`.
export const LOG = "signxline.log";

// The time in a line of the log. From the start of the line, because a page error can
// contain any text.
export const TIME = String.raw`^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d+Z`;

// In milliseconds.
export const POLL = 100;
// The most until a process is gone that was forced to end.
const FORCED = 10_000;
// The most until the session bus is there, and between asking it to end and forcing it.
const BUS_START = 60_000;
const BUS_END = 5_000;

const BUS_PROGRAM = "/usr/bin/dbus-daemon";
// The most bytes that Linux takes for the path of a socket.
const MAX_SOCKET = 107;

const IS_WINDOWS = process.platform === "win32";

// Folders of its own for the app, on Linux. Its web view uses them too.
export function xdgFolders(dir) {
  const names = ["XDG_CACHE_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"];
  return Object.fromEntries(names.map((name) => [name, join(dir, name)]));
}

// What says where the session bus is. The D-Bus specification wants every other byte of
// the path escaped.
function busAddress(socket) {
  const escaped = [...Buffer.from(socket)].map((byte) => {
    const char = String.fromCharCode(byte);
    return /[-0-9A-Za-z_/.*]/.test(char) ? char : `%${byte.toString(16).padStart(2, "0")}`;
  });
  return { DBUS_SESSION_BUS_ADDRESS: `unix:path=${escaped.join("")}` };
}

// The address of a session bus that isn't there, on Linux. Otherwise a signxline that is
// running already would take the start, and the app would end. It isn't enough to remove
// the variable, because the app would then find the bus in XDG_RUNTIME_DIR.
export function deadBus(dir) {
  return busAddress(join(dir, "no-bus"));
}

// Only what the bus needs. It names no folders for services, so it starts no programs of
// the system. The policy is that of /usr/share/dbus-1/session.conf. An escaped address has
// no character that means something in XML.
function busConfig(address) {
  return `<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>${address}</listen>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
`;
}

// Whether something listens at this socket. Its file is there a moment earlier.
async function isListening(path) {
  const socket = connect(path);
  try {
    await once(socket, "connect");
    return true;
  } catch {
    return false;
  } finally {
    socket.destroy();
  }
}

// Starts a session bus with its files in `dir`, on Linux. Returns its process, which the
// caller has to `end`, and what the environment of the app needs. Throws if there is no
// bus. `stop` is an `AbortSignal` that ends the wait, with the reason as a text.
export async function startBus(dir, { program = BUS_PROGRAM, stop } = {}) {
  const socket = join(dir, "bus");
  const length = Buffer.byteLength(socket);
  if (length > MAX_SOCKET) {
    throw new Error(
      `the path of the bus has ${length} bytes, and a socket can have ${MAX_SOCKET}: ${socket}`,
    );
  }
  const env = busAddress(socket);
  const config = join(dir, "bus.conf");
  writeFileSync(config, busConfig(env.DBUS_SESSION_BUS_ADDRESS));

  let daemon;
  try {
    daemon = await launch(program, ["--nofork", `--config-file=${config}`]);
  } catch (error) {
    if (error.code === "ENOENT") {
      throw new Error(`${program} is missing; install the package dbus`);
    }
    throw error;
  }
  const limit = performance.now() + BUS_START;
  while (daemon.ended === null && !stop?.aborted && performance.now() < limit) {
    if (await isListening(socket)) {
      return { daemon, env };
    }
    await sleep(POLL);
  }
  // Before `end`, which ends it.
  const { ended } = daemon;

  let reason = `the session bus isn't there after ${BUS_START / 1000} s`;
  if (stop?.aborted) {
    reason = `stopped by ${stop.reason}`;
  } else if (ended !== null) {
    reason = `the session bus ended by itself, with ${ended}`;
  }
  throw new Error((await endBus(daemon)) ? reason : `${reason}, and it can't be ended`);
}

// Returns whether the bus is gone.
export function endBus(daemon) {
  return end(daemon, BUS_END);
}

// An `AbortSignal` with the name of the signal that this script got. The app is in
// another process group, so it wouldn't get it. The handlers stay, so that a second
// Ctrl+C doesn't leave the app behind.
export function stopOnSignals() {
  const stop = new AbortController();
  for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) {
    process.on(signal, () => stop.abort(signal));
  }
  return stop.signal;
}

// Throws if the program can't be started. What it prints goes to stderr.
export async function launch(executable, args, { env = process.env, cwd } = {}) {
  // As a path, so that a bare name isn't looked up in PATH.
  const child = spawn(resolve(executable), args, {
    // A process group of its own, which `end` needs. On Windows it would only open
    // a console.
    detached: !IS_WINDOWS,
    stdio: ["ignore", 2, 2],
    env,
    cwd,
  });
  // `ended` says how, once the app has ended.
  const app = { pid: child.pid, ended: null };
  child.once("exit", (code, signal) => {
    app.ended = signal === null ? `exit code ${code}` : `signal ${signal}`;
  });
  // Otherwise this script would wait forever for an app that can't be ended.
  child.unref();
  await once(child, "spawn");
  return app;
}

// Returns whether the condition came true in time.
export async function waitFor(condition, most) {
  const limit = performance.now() + most;
  while (!condition()) {
    if (performance.now() >= limit) {
      return false;
    }
    await sleep(POLL);
  }
  return true;
}

// Signal 0 only asks whether there is a process in the group.
function signalGroup(pid, signal) {
  try {
    process.kill(-pid, signal);
    return true;
  } catch (error) {
    // macOS reports EPERM for a group whose last processes are just ending.
    return error.code !== "ESRCH";
  }
}

// Ends the app and everything it started, also if the app itself has already
// ended. Returns whether all is gone. Never by name, because a developer's own
// signxline may be running.
//
// macOS starts the web view's processes itself, outside of the group. They end
// when the app does.
export async function end(app, grace) {
  if (IS_WINDOWS) {
    // After its end, the number can belong to another process. What the app left
    // behind can't be found then.
    if (app.ended === null) {
      spawnSync("taskkill", ["/PID", String(app.pid), "/T", "/F"], {
        stdio: "ignore",
        timeout: FORCED,
        windowsHide: true,
      });
    }
    return waitFor(() => app.ended !== null, FORCED);
  }
  const isGone = () => !signalGroup(app.pid, 0);
  signalGroup(app.pid, "SIGTERM");
  if (await waitFor(isGone, grace)) {
    return true;
  }
  signalGroup(app.pid, "SIGKILL");
  return waitFor(isGone, FORCED);
}
