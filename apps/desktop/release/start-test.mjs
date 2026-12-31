// Starts the built app and checks in its log that the page works.
//
//   node release/start-test.mjs <executable>
//
// Waits up to 60 s for `page ready`, then 5 s more, and ends the app. Any line
// with the level ERROR is a failure. Exit code 0, or 1 with one line per problem.
// What the app prints goes to stderr and isn't judged.
//
// On Linux, the app gets new folders for its settings, its data and its log, and the
// address of a session bus that isn't there. So it has nothing to do with a signxline that
// is running already, and this also shows that it works without a session bus.
//
// On macOS and Windows it uses the folders of whoever runs this, like any other start of
// it. Only what was added to the log since the start counts, and this script deletes
// nothing there. Another signxline that runs meanwhile writes to the same log. So its lines
// count too, and its `page ready` could hide that the tested app never got there. On
// Windows, it also takes the start, and the tested app ends.

import {
  closeSync,
  fstatSync,
  mkdtempSync,
  openSync,
  readFileSync,
  rmSync,
  statSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, posix, resolve, win32 } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

import { deadBus, end, launch, LOG, POLL, stopOnSignals, TIME, xdgFolders } from "./lib/app.mjs";
import { attempt, isMain, readOptions, report } from "./lib/cli.mjs";
import { decodeUtf8 } from "./lib/data.mjs";

const CONFIG = new URL("../src-tauri/tauri.conf.json", import.meta.url);

// The same name is in `log.rs`.
const PREVIOUS = "signxline.log.1";

// In milliseconds: the most until `page ready`, the wait after it, and the most
// between asking the app to end and forcing it.
export const TIMES = { ready: 60_000, after: 5_000, end: 5_000 };

const READY_LINE = new RegExp(`${TIME}  INFO signxline_desktop_lib(::\\w+)*: page ready$`);
const ERROR_LINE = new RegExp(`${TIME} ERROR `);

function readVariable(env, name) {
  if (!env[name]) {
    throw new Error(`${name} is not set`);
  }
  return env[name];
}

// Where Tauri puts the log. Throws if the environment doesn't say it.
export function logFolder(platform, env, identifier) {
  switch (platform) {
    case "linux": {
      // A relative one is ignored, as the XDG specification says.
      const data = posix.isAbsolute(env.XDG_DATA_HOME ?? "")
        ? env.XDG_DATA_HOME
        : posix.join(readVariable(env, "HOME"), ".local", "share");
      return posix.join(data, identifier, "logs");
    }
    case "darwin":
      return posix.join(readVariable(env, "HOME"), "Library", "Logs", identifier);
    case "win32":
      return win32.join(readVariable(env, "LOCALAPPDATA"), identifier, "logs");
    default:
      throw new Error(`the app isn't made for ${platform}`);
  }
}

// The file's number in the file system, and its content. Null if there is no such
// file. Both come from the open file, so they belong together even if the app
// renames it now.
function readLog(path) {
  let file;
  try {
    file = openSync(path, "r");
  } catch (error) {
    if (error.code === "ENOENT") {
      return null;
    }
    throw error;
  }
  try {
    return { ino: fstatSync(file, { bigint: true }).ino, bytes: readFileSync(file) };
  } finally {
    closeSync(file);
  }
}

// Remembers where the log ends now. The returned function gives what was added
// since, as one buffer per file, or null if there is no log.
//
// A rotation is found by the file's number, which a renamed file keeps. The size
// alone isn't enough, because the new file can be larger than the old one was. A
// smaller size with the same number means that the app emptied the file, which it
// does if it can't rename it. Lines are lost then, and also after a second
// rotation, so both are errors. They stay unseen only if the number is the same
// and the file has grown past its old size again before it is read here.
function followLog(dir) {
  const path = join(dir, LOG);
  const stat = statSync(path, { bigint: true, throwIfNoEntry: false });
  let first = stat === undefined ? null : { ino: stat.ino, size: Number(stat.size) };
  return () => {
    const log = readLog(path);
    if (first === null) {
      if (log === null) {
        return null;
      }
      first = { ino: log.ino, size: 0 };
    }
    const isFirst = (file) => file?.ino === first.ino && file.bytes.length >= first.size;
    if (isFirst(log)) {
      return [log.bytes.subarray(first.size)];
    }
    const previous = readLog(join(dir, PREVIOUS));
    if (!isFirst(previous)) {
      throw new Error("lines are lost: it was emptied, removed or rotated more than once");
    }
    // Without a log, the app is just between renaming it and making the new one.
    return [previous.bytes.subarray(first.size), ...(log === null ? [] : [log.bytes])];
  };
}

// The app may be writing a line right now, so an unfinished one counts only at the
// end. Each file is split on its own, so that such a line can't hide the next one.
function splitLines(buffers, isEnd) {
  return buffers.flatMap((bytes) => {
    const parts = bytes.toString("utf8").split("\n");
    return isEnd ? parts : parts.slice(0, -1);
  });
}

function judge(buffers, isEnd) {
  const lines = splitLines(buffers, isEnd);
  return {
    isReady: lines.some((line) => READY_LINE.test(line)),
    errors: lines.filter((line) => ERROR_LINE.test(line)),
  };
}

// Returns when the test is over, with the reason if that is a problem. The errors
// in the log end it too, but they are read again after the app's end. `onReady` is
// optional. It is called once the page is ready, and the wait after that begins when its
// promise is done, which never fails.
async function watch(app, readAdded, times, stop, onReady) {
  let limit = performance.now() + times.ready;
  let isReady = false;
  for (;;) {
    // Before the log is read, so that it has all that was written until then.
    const { ended } = app;
    const now = performance.now();

    const found = judge(readAdded() ?? [], false);
    if (found.isReady && !isReady) {
      isReady = true;
      limit = performance.now() + times.after;
      if (onReady !== undefined) {
        limit = Infinity;
        onReady().then(() => {
          limit = performance.now() + times.after;
        });
      }
    }
    if (stop?.aborted) {
      return [`stopped by ${stop.reason}`];
    }
    if (ended !== null) {
      const when = isReady ? "after" : "before";
      return [`the app ended by itself ${when} "page ready", with ${ended}`];
    }
    if (found.errors.length > 0) {
      return [];
    }
    if (now >= limit) {
      return isReady ? [] : [`no "page ready" in ${times.ready / 1000} s`];
    }
    await sleep(POLL);
  }
}

// Starts the app, and ends it in any case. `logs` is the folder of its log, and `env`
// its environment. `stop` is an `AbortSignal` that ends the test early, with the reason
// as a text. Returns the problems, none if all is fine.
//
// `whenReady` is for a test that does more with the running app. It is called once, after
// `page ready`, and gets `stop` and `readLines`, which returns the complete lines that were
// added to the log since the start. It returns a promise of its problems. The app is
// watched on meanwhile, and not ended before that promise is done.
export async function startTest({
  executable,
  args = [],
  logs,
  env = process.env,
  times = TIMES,
  stop,
  whenReady,
}) {
  const problems = [];
  const path = join(logs, LOG);
  const readAdded = attempt(problems, path, () => followLog(logs));
  if (readAdded === undefined) {
    return problems;
  }
  let app;
  try {
    app = await launch(executable, args, { env });
  } catch (error) {
    return [`the app can't be started: ${error.message}`];
  }

  let more = Promise.resolve([]);
  const onReady = () => {
    const readLines = () => splitLines(readAdded() ?? [], false);
    more = whenReady({ stop, readLines }).catch((error) => [error.message]);
    return more;
  };
  try {
    const then = whenReady === undefined ? undefined : onReady;
    problems.push(...(await watch(app, readAdded, times, stop, then)));
  } catch (error) {
    problems.push(`${path}: ${error.message}`);
  }
  // Also after a problem, because it can have started something that it has to end.
  problems.push(...(await more));
  if (!(await end(app, times.end))) {
    problems.push("the app or a program that it started can't be ended");
  }
  attempt(problems, path, () => {
    const added = readAdded();
    if (added === null) {
      throw new Error("there is no log file");
    }
    problems.push(...judge(added, true).errors.map((line) => `in the log: ${line}`));
  });
  // A log that can't be read is found twice.
  return [...new Set(problems)];
}

// What the command needs to start the app: its environment `env` and the folder of its log
// `logs`. On Linux, `own` is a new folder with everything of the app, which is removed when
// this script ends, and elsewhere null. `name` is the start of its name. Undefined if
// something is missing, which is added to the problems.
export function prepareStart(problems, name) {
  const env = { ...process.env };
  let own = null;
  if (process.platform === "linux") {
    own = attempt(problems, "temporary folder", () =>
      // The app ignores a relative path and would use the real folders.
      mkdtempSync(join(resolve(tmpdir()), `${name}-`)),
    );
    if (own === undefined) {
      return undefined;
    }
    process.once("exit", () => rmSync(own, { recursive: true, force: true }));
    Object.assign(env, xdgFolders(own), deadBus(own));
  }
  const logs = attempt(problems, "log folder", () => {
    const { identifier } = JSON.parse(decodeUtf8(readFileSync(CONFIG)));
    return logFolder(process.platform, env, identifier);
  });
  return logs === undefined ? undefined : { own, env, logs };
}

async function main(args) {
  const files = readOptions(args, [], true)?.files ?? [];
  if (files.length !== 1 || files[0] === "") {
    console.error("usage: node release/start-test.mjs <executable>");
    return 1;
  }
  const problems = [];
  const start = prepareStart(problems, "start-test");
  if (start === undefined) {
    return report(problems);
  }

  const { env, logs } = start;
  problems.push(...(await startTest({ executable: files[0], logs, env, stop: stopOnSignals() })));
  if (problems.length === 0) {
    console.log("start ok: the page is ready, and there is no error in the log");
  }
  return report(problems);
}

if (isMain(import.meta.url)) {
  process.exitCode = await main(process.argv.slice(2));
}
