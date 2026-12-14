// Starts and ends the app, for the start test and the update test.

import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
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

const IS_WINDOWS = process.platform === "win32";

// Folders of its own for the app, on Linux. Its web view uses them too.
export function xdgFolders(dir) {
  const names = ["XDG_CACHE_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"];
  return Object.fromEntries(names.map((name) => [name, join(dir, name)]));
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
