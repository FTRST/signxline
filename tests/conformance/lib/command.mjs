// Starts other programs, and stops them when the run is stopped.
//
// Each gets a process group of its own. So Ctrl-C reaches only the harness,
// which ends them in order and can still use `docker` to clean up.

import { spawn } from "node:child_process";
import { hide } from "./secrets.mjs";

const running = new Set();
let stopped = null;

// The end of what a program said. The cut comes last: a secret without its start
// is not recognised.
const lastWords = (text) => hide(text.trim()).slice(-2000);

function end(child, signal) {
  try {
    process.kill(-child.pid, signal);
  } catch {
    // It has ended already.
  }
}

// Asks a program to end, and makes it if it still runs after 5 s.
function terminate(child) {
  end(child, "SIGTERM");
  setTimeout(() => running.has(child) && end(child, "SIGKILL"), 5000).unref();
}

// Ends every program. No other starts until `resume`.
export function stopAll(reason) {
  stopped = reason;
  running.forEach(terminate);
}

export function resume() {
  stopped = null;
}

function start(program, args, { env = process.env } = {}) {
  if (stopped) {
    throw new Error(stopped);
  }
  const child = spawn(program, args, { env, detached: true, stdio: "pipe" });
  running.add(child);
  child.on("close", () => running.delete(child));
  // A program that doesn't read its input isn't an error by itself.
  child.stdin.on("error", () => {});
  return child;
}

const mistakes = new Set();

// Whether an error is the harness's own: no program that was started is to
// blame for it.
export const isMistake = (error) => mistakes.has(error);

// For the handlers of a program, which `failed` hears of if one of them throws.
// Nothing else would settle the promise then, and whoever waits for it would
// never clean up.
const guard = (failed) => (handler) => (...args) => {
  try {
    handler(...args);
  } catch (error) {
    mistakes.add(error);
    failed(error);
  }
};

// Runs a program to its end and gives `{status, stdout, stderr}`. An exit status
// other than 0 is an error, unless `check` is false; a program that can't be
// started or takes longer than `timeout` always is one. The error for the time
// has what was said until then, as it was said, in `stdout` and `stderr`.
export function run(program, args, { input = "", timeout = 300_000, check = true, onStderr, ...options } = {}) {
  return new Promise((resolve, reject) => {
    const child = start(program, args, options);
    const name = hide([program, ...args.slice(0, 3)].join(" "));
    const out = { stdout: [], stderr: [] };
    let late = false;
    const guarded = guard((error) => {
      clearTimeout(timer);
      if (running.has(child)) {
        terminate(child);
      }
      reject(error);
    });
    const timer = setTimeout(guarded(() => {
      late = true;
      terminate(child);
    }), timeout);
    for (const stream of ["stdout", "stderr"]) {
      child[stream].on("data", guarded((data) => {
        out[stream].push(data);
        if (stream === "stderr") onStderr?.(data);
      }));
    }
    child.on("error", guarded((error) => {
      clearTimeout(timer);
      running.delete(child);
      reject(new Error(`${name}: ${error.message}`));
    }));
    child.on("close", guarded((status, signal) => {
      clearTimeout(timer);
      const stdout = Buffer.concat(out.stdout);
      const stderr = Buffer.concat(out.stderr).toString();
      if (stopped) {
        reject(new Error(stopped));
      } else if (late) {
        reject(Object.assign(new Error(`${name}: no end after ${timeout / 1000} s`), { stdout, stderr }));
      } else if (check && status !== 0) {
        const last = lastWords(stderr.trim() ? stderr : stdout.toString());
        reject(new Error(`${name}: ${signal ?? `exit status ${status}`}: ${last}`));
      } else {
        resolve({ status, stdout, stderr });
      }
    }));
    child.stdin.end(input);
  });
}

// Starts a program that keeps running, and waits for its first line.
export function serve(program, args, options = {}) {
  return new Promise((resolve, reject) => {
    const child = start(program, args, options);
    let out = "";
    let err = "";
    const fail = (why) => {
      clearTimeout(timer);
      end(child, "SIGKILL");
      reject(new Error(`${program}: ${why}: ${lastWords(err)}`));
    };
    let started = false;
    const guarded = guard((error) => {
      clearTimeout(timer);
      end(child, "SIGKILL");
      if (started) {
        // Nobody waits for the promise any more. So this goes where Node tells
        // of an exception that nobody catches.
        throw error;
      }
      reject(error);
    });
    const timer = setTimeout(guarded(() => fail("no answer after five minutes")), 300_000);
    child.stderr.on("data", guarded((data) => (err += data)));
    child.stdout.on("data", guarded((data) => {
      out += data;
      if (out.includes("\n")) {
        clearTimeout(timer);
        started = true;
        resolve({ line: out.split("\n", 1)[0], stop: () => end(child, "SIGKILL") });
      }
    }));
    child.on("error", guarded((error) => {
      running.delete(child);
      fail(error.message);
    }));
    child.on("close", guarded((status) => fail(`it ended with status ${status}`)));
  });
}

// Starts a program that `stopAll` leaves alone, as cleaning up needs it. Gives
// its stop function and whether it has already ended.
export function keepRunning(program, args) {
  const child = spawn(program, args, { detached: true, stdio: "ignore" });
  let ended = false;
  child.once("close", () => { ended = true; });
  child.once("error", () => { ended = true; });
  child.unref();
  return { stop: () => end(child, "SIGTERM"), ended: () => ended };
}

// What `docker` prints, without the line break at the end.
export async function docker(args, options) {
  return (await run("docker", args, options)).stdout.toString().trim();
}

// Whether `docker` is Podman's command of that name.
let podman;
export async function isPodman() {
  podman ??= /podman/i.test(await docker(["--version"], { timeout: 5000 }));
  return podman;
}

// Each line waits for the harness to check it before the client goes on.
export async function* dialogue(program, args, timeout = 300_000) {
  const child = start(program, args);
  const closed = new Promise(resolve => {
    child.on("error", () => resolve(null));
    child.on("close", resolve);
  });
  // Neither a backtrace nor a malformed line belongs in a log.
  child.stderr.resume();
  const timer = setTimeout(() => terminate(child), timeout);
  try {
    let pending = "";
    for await (const chunk of child.stdout.setEncoding("utf8")) {
      pending += chunk;
      while (pending.includes("\n")) {
        const end = pending.indexOf("\n");
        let answer;
        try {
          answer = JSON.parse(pending.slice(0, end));
        } catch {
          throw new Error("invalid smoke response");
        }
        pending = pending.slice(end + 1);
        yield answer;
        if (!answer?.done) child.stdin.write("ok\n");
      }
    }
    if (pending || await closed !== 0) throw new Error("smoke client stopped");
  } finally {
    clearTimeout(timer);
    if (running.has(child)) terminate(child);
    await closed;
  }
}
