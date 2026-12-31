// Updates an installed app, and checks that it refuses bad updates (spec §8).
//
//   node release/update-test.mjs
//
// Builds and packages the app twice, as 0.1.0 and 0.1.1, with the feature `update-test`
// and keys made for this run. Then it serves 0.1.1 to a fresh installation of 0.1.0, once
// for each case, and looks at what is installed afterwards. One line per case on stdout,
// the reasons on stderr. Exit code 0, or 1 after any problem.
//
// It needs the npm packages, the downloaded crates and the licence texts, and on Linux a
// screen. The builds have a target folder of their own, `src-tauri/target/update-test`, so
// that nobody takes one for a normal build.
//
// - Windows: uses the real installer and the real folder. So it doesn't run where signxline
//   is installed.
// - macOS: installs into a temporary folder. The web view keeps its own data in ~/Library,
//   as for any other start of the app, and that isn't removed.
// - Linux: the app doesn't install updates (spec §5.3). There is one case: it says that
//   there is one, and changes nothing. It runs from a temporary folder.
//
// Everything else is removed at the end, also after a failure. With UPDATE_TEST_KEEP=1 the
// temporary folder stays, with what the last case left in it.
//
// On GitHub, it stops by itself after 30 minutes and says what was running. A job that
// reaches its own limit can end without a log.

import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { once } from "node:events";
import {
  copyFileSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
  statfsSync,
  writeFileSync,
} from "node:fs";
import { createServer } from "node:http";
import { freemem, tmpdir, totalmem } from "node:os";
import { basename, join, posix, resolve, win32 } from "node:path";
import { fileURLToPath } from "node:url";

import { cleanDeb } from "./clean-deb.mjs";
import { hasMarker, MARKER } from "./find-marker.mjs";
import {
  deadBus,
  end,
  launch,
  LOG,
  stopOnSignals,
  TIME,
  waitFor,
  xdgFolders,
} from "./lib/app.mjs";
import { attempt, isMain, oneLine, report } from "./lib/cli.mjs";
import { decodeUtf8 } from "./lib/data.mjs";
import { decodePublicKey, decodeSignature, verifySignature } from "./lib/minisign.mjs";
import { makeSigner } from "./lib/test-signer.mjs";
import { isVersion } from "./lib/version.mjs";
import { MAX_BYTES, releaseFiles } from "./manifest.mjs";
import { startTest } from "./start-test.mjs";

const DESKTOP = fileURLToPath(new URL("../", import.meta.url));
const SOURCE = join(DESKTOP, "src-tauri");
const TAURI = join(DESKTOP, "node_modules", "@tauri-apps", "cli", "tauri.js");
const TARGET = join(SOURCE, "target", "update-test");
const BUNDLES = join(TARGET, "release", "bundle");
const PACKAGE_CONFIG = "tauri.package.conf.json";

export { MARKER };
export const OLD = "0.1.0";
export const NEW = "0.1.1";

const PROGRAM = "signxline-desktop";

// In milliseconds, and each is the most except `after`.
const TIMES = {
  build: 90 * 60_000,
  // Any other program: an installer, tar, PowerShell.
  program: 5 * 60_000,
  // From the start of the app until the update is over. On Windows, an installer runs
  // meanwhile.
  update: 3 * 60_000,
  // How long the app is watched after that. It could still do something wrong.
  after: 5_000,
  // Between asking a process to end and forcing it.
  end: 5_000,
  // Until the uninstaller is done, and until a folder can be removed. On Windows, it can't
  // while a process of the web view still has a file open.
  uninstall: 60_000,
  remove: 30_000,
  // On GitHub only, for everything but the cleaning up. This takes less than 20 there. The
  // job ends after 60 minutes. A program that hangs can use up most of what is left then.
  all: 30 * 60_000,
  // Until a list of the processes is there.
  list: 60_000,
};

// What the cases expect

// The lines of the log, without the time. A refused update has one line with the app's own
// error and then the plugin's, which only the feature adds. `update.rs` has a test for them.
const CRATE = "signxline_desktop_lib";
const UPDATE = `${CRATE}::update:`;
const STARTED = new RegExp(`^INFO ${CRATE}: signxline (\\S+) started$`);
const READY = `INFO ${CRATE}::commands: page ready`;
const AVAILABLE = `INFO ${UPDATE} version ${NEW} is available`;
const INSTALLING = `INFO ${UPDATE} installing version ${NEW}`;

function refused(offer, reason) {
  return { offer, downloads: true, installs: false, failure: `BadSignature (${reason})` };
}

const MISMATCH = `{ signed: "${OLD}", announced: "${NEW}" }`;

// The cases where the app installs updates itself.
export const CASES = {
  good: { offer: "good", downloads: true, installs: true, failure: null },
  changed: refused("changed", "Minisign; Minisign(InvalidSignature)"),
  old: refused("old", `SignedVersionMismatch; SignedVersionMismatch ${MISMATCH}`),
  "no version": refused("no version", "MissingSignedVersion; MissingSignedVersion"),
  "other key": refused("other key", "Minisign; Minisign(UnexpectedKeyId)"),
};

// The one for Linux.
export const NOTICE_CASES = {
  notice: { offer: "good", downloads: false, installs: false, failure: null },
};

// What the server offers

// The entries of `latest.json` for each kind of file.
const ENTRIES = {
  app: ["darwin-aarch64", "darwin-x86_64"],
  exe: ["windows-x86_64"],
  deb: ["linux-x86_64"],
};

// `manifest.mjs` can't make this one, because it wants the files of all platforms and an
// address with HTTPS. So this makes the same text with the entries of one platform, and a
// test compares the two.
export function makeManifest({ kind, url, signature }) {
  const manifest = {
    version: NEW,
    notes: "From the update test",
    pub_date: new Date().toISOString(),
    platforms: Object.fromEntries(ENTRIES[kind].map((target) => [target, { signature, url }])),
  };
  return `${JSON.stringify(manifest, null, 2)}\n`;
}

// One offer for each case. `data` has the two update files by their version, and
// `signatures` those of `good`, `old`, `no version` and `other key`.
export function makeOffers({ kind, base, data, signatures }) {
  const offer = (version, signature, bytes = data[version]) => {
    // The old file comes from its own address, as someone would do who can only change
    // `latest.json`.
    const path = `/${releaseFiles(version)[kind]}`;
    const manifest = makeManifest({ kind, url: `${base}${path}`, signature });
    return { path, data: bytes, signature, manifest };
  };
  const changed = Buffer.from(data[NEW]);
  changed[changed.length >> 1] ^= 1;
  return {
    good: offer(NEW, signatures.good),
    changed: offer(NEW, signatures.good, changed),
    old: offer(OLD, signatures.old),
    "no version": offer(NEW, signatures["no version"]),
    "other key": offer(NEW, signatures["other key"]),
  };
}

// What the check of a release says about each offer. Null if the signature is good.
const REASONS = {
  good: null,
  changed: "the file is not what was signed",
  old: `signed for version ${OLD}, not ${NEW}`,
  "no version": "signed without a version",
  "other key": "signed with another key",
};

// Each offer must be bad in exactly its own way. Otherwise the app could refuse one
// because this script made a mistake. Returns the problems.
export function checkOffers(offers, { publicKey, otherKey }) {
  const check = (name, key, version, expected) => {
    const { data, signature } = offers[name];
    let reason = null;
    try {
      verifySignature({
        publicKey: decodePublicKey(key),
        signature: decodeSignature(signature),
        data,
        version,
      });
    } catch (error) {
      reason = error.message;
    }
    const text = (value) => value ?? "a good signature";
    return reason === expected
      ? []
      : [`the offer "${name}" for ${version}: ${text(reason)}, expected ${text(expected)}`];
  };
  const size = offers.good.data.length;
  return [
    ...Object.entries(REASONS).flatMap(([name, reason]) => check(name, publicKey, NEW, reason)),
    // Nothing else is wrong with these two.
    ...check("old", publicKey, OLD, null),
    ...check("other key", otherKey, NEW, null),
    ...(size > MAX_BYTES ? [`the update has ${size} bytes, and the app takes ${MAX_BYTES}`] : []),
  ];
}

// What the server has at which path.
export function filesOf(offer) {
  return { "/latest.json": offer.manifest, [offer.path]: offer.data };
}

// Starts a server for this computer only. It has no files until `serve` is called.
export async function startServer() {
  let files = new Map();
  let requests = [];
  const server = createServer((request, response) => {
    requests.push(`${request.method} ${request.url}`);
    const body = request.method === "GET" ? files.get(request.url) : undefined;
    response.writeHead(body === undefined ? 404 : 200, {
      "content-length": body === undefined ? 0 : Buffer.byteLength(body),
      connection: "close",
    });
    response.end(body);
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  return {
    base: `http://127.0.0.1:${server.address().port}`,
    // Serves these files and nothing else from now on. Returns the requests since the
    // last call.
    serve(next) {
      files = new Map(Object.entries(next));
      const before = requests;
      requests = [];
      return before;
    },
    async close() {
      const closed = once(server, "close");
      server.close();
      server.closeAllConnections();
      await closed;
    },
  };
}

// Judging a case

// The starts of the app in its log, each with its lines. The log of a case is far too
// short to be rotated. `strange` has what doesn't belong to a start.
function readStarts(text) {
  const format = new RegExp(`${TIME} +([A-Z]+ .*)$`);
  const starts = [];
  const strange = [];
  for (const line of text.split("\n").filter((line) => line !== "")) {
    const content = format.exec(line)?.[1];
    const version = STARTED.exec(content ?? "")?.[1];
    if (version !== undefined) {
      starts.push({ version, lines: [] });
    } else if (content === undefined || starts.length === 0) {
      strange.push(line);
    } else {
      starts.at(-1).lines.push(content);
    }
  }
  return { starts, strange };
}

function isInfo(line) {
  return line.startsWith("INFO ");
}

// Whether the first part of a case is over, in a good or a bad way: the page is ready, and
// either the app was started again, or it has logged a failure or all that it should do.
export function isUpdateOver(text, { downloads }) {
  // The app may be writing a line right now.
  const { starts } = readStarts(text.slice(0, text.lastIndexOf("\n") + 1));
  if (!starts.at(-1)?.lines.includes(READY)) {
    return false;
  }
  const { lines } = starts[0];
  return (
    starts.length > 1 ||
    lines.some((line) => !isInfo(line)) ||
    (!downloads && lines.includes(AVAILABLE))
  );
}

// Judges the log of a whole case. It must have exactly two starts: the one that looks for
// the update, and the next one. Returns the problems.
export function judgeLog(text, { installs, failure }) {
  const { starts, strange } = readStarts(text);
  const problems = strange.map((line) => `strange line in the log: ${line}`);
  if (starts.length !== 2) {
    problems.push(`starts of the app in the log: ${starts.length} instead of 2`);
  }
  const expected = [
    {
      version: OLD,
      lines: [
        AVAILABLE,
        // The page may not get ready before the app is replaced.
        installs ? INSTALLING : READY,
        ...(failure === null ? [] : [`WARN ${UPDATE} the update failed: ${failure}`]),
      ],
    },
    { version: installs ? NEW : OLD, lines: [READY] },
  ];
  for (const [index, { version, lines }] of starts.slice(0, 2).entries()) {
    const where = `start ${index + 1}`;
    if (version !== expected[index].version) {
      problems.push(`${where} is version ${version} instead of ${expected[index].version}`);
    }
    const needed = [`INFO ${UPDATE} ${MARKER} ${version}`, ...expected[index].lines];
    for (const line of needed) {
      const count = lines.filter((other) => other === line).length;
      if (count !== 1) {
        problems.push(`${where} must have this line once, not ${count} times: ${line}`);
      }
    }
    // Every warning and error, and everything that the updater does.
    const matters = (line) => !isInfo(line) || line.startsWith(`INFO ${UPDATE}`);
    const unexpected = lines.filter((line) => matters(line) && !needed.includes(line));
    problems.push(...unexpected.map((line) => `${where} has an unexpected line: ${line}`));
  }
  return problems;
}

// Each of these paths must have been asked for once, or the case proves nothing, and
// nothing else. Returns the problems.
export function judgeRequests(requests, paths) {
  const expected = paths.map((path) => `GET ${path}`);
  return [
    ...expected
      .filter((request) => !requests.includes(request))
      .map((request) => `the app never sent ${request}`),
    ...requests
      .filter((request, index) => !expected.includes(request) || requests.indexOf(request) < index)
      .map((request) => `unexpected request: ${request}`),
  ];
}

// Compares what is installed before and after a case. The version is null where it can't
// be read. Returns the problems.
export function judgeInstalled(before, after, { installs }) {
  const version = installs ? NEW : OLD;
  const isSame = before.hash === after.hash;
  return [
    ...(after.version === null || after.version === version
      ? []
      : [`version ${after.version} is installed instead of ${version}`]),
    ...(isSame === !installs
      ? []
      : [isSame ? "the old executable is still there" : "the executable has changed"]),
  ];
}

// Reading versions

// Tauri writes the file as XML.
export function plistVersion(text) {
  const entry = /<key>CFBundleShortVersionString<\/key>\s*<string>([^<]*)<\/string>/g;
  const found = [...text.matchAll(entry)];
  if (found.length !== 1) {
    throw new Error(`Info.plist has ${found.length} versions instead of one`);
  }
  return plainVersion(found[0][1]);
}

// What PowerShell prints.
export function plainVersion(text) {
  const version = text.trim();
  if (!isVersion(version)) {
    throw new Error(`not a version: ${version}`);
  }
  return version;
}

// Programs and processes

// Says on stderr what begins now, so that the log of a test that hangs shows where.
function announce(text) {
  console.error(`update test: ${text}`);
}

// Runs a longer program to its end. What it prints goes to stderr.
async function run(what, program, args, { stop, most = TIMES.program, ...options } = {}) {
  announce(what);
  const started = await launch(program, args, options);
  await waitFor(() => started.ended !== null || stop?.aborted, most);
  if (started.ended === null) {
    const reason = stop?.aborted ? `${what} was stopped` : `${what} takes too long`;
    const isGone = await end(started, TIMES.end);
    throw new Error(isGone ? reason : `${reason}, and it can't be ended`);
  }
  if (started.ended !== "exit code 0") {
    throw new Error(`${what} ended with ${started.ended}`);
  }
}

// Runs a short one and returns what it prints.
function read(program, args, options = {}) {
  const { error, status, stdout, stderr } = spawnSync(program, args, {
    encoding: "utf8",
    timeout: TIMES.program,
    windowsHide: true,
    ...options,
  });
  if (error !== undefined) {
    throw error;
  }
  if (status !== 0) {
    throw new Error(`${basename(program)}: ${stderr.trim()}`);
  }
  return stdout;
}

// The script must not have double quotes, which Windows would take for its own. Values go
// through the environment.
function powershell(script, values = {}, options = {}) {
  // From a newer PowerShell, the old one would inherit modules that it can't load.
  const env = Object.entries(process.env).filter(
    ([name]) => name.toUpperCase() !== "PSMODULEPATH",
  );
  const setup = [
    "$ErrorActionPreference = 'Stop'",
    // A path can have any character. Without a console, there is nothing to set.
    "try { [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false } catch {}",
  ];
  return read(
    "powershell",
    ["-NoProfile", "-NonInteractive", "-Command", [...setup, script].join("; ")],
    { env: { ...Object.fromEntries(env), ...values }, ...options },
  );
}

// What can explain a hang, as lines: the memory, the disks and the processes, without their
// arguments, which can hold anything.
export function describeMachine() {
  const gib = (bytes) => `${(bytes / 2 ** 30).toFixed(1)} GiB`;
  const lines = [`${gib(freemem())} of ${gib(totalmem())} of the memory are free`];
  const add = (what, get) => {
    try {
      lines.push(...get());
    } catch (error) {
      lines.push(`${what}: ${error.message}`);
    }
  };
  // On GitHub's Windows, these can be two disks.
  for (const [what, dir] of [
    ["the disk with the builds", DESKTOP],
    ["the disk with the temporary folder", tmpdir()],
  ]) {
    add(what, () => {
      const { bavail, bsize } = statfsSync(dir);
      return [`${gib(bavail * bsize)} of ${what} are free`];
    });
  }
  add("processes", () => {
    const options = { timeout: TIMES.list };
    // Not from WMI as in `listProcesses`, because that could be what hangs.
    const text =
      process.platform === "win32"
        ? powershell(
            "'ID, CPU seconds, MiB, name'; Get-Process | Sort-Object CPU -Descending |" +
              " ForEach-Object { '{0} {1:n0} {2:n0} {3}' -f" +
              " $_.Id, $_.CPU, ($_.WorkingSet64 / 1MB), $_.ProcessName }",
            {},
            options,
          )
        : read("ps", ["-A", "-o", "pid,ppid,time,rss,comm"], options);
    return text.split(/\r?\n/).filter((line) => line.trim() !== "");
  });
  return lines;
}

// `stop`, or a limit of time if that comes first. `onLimit` is called right before, when
// what `launch` started still runs. A program that `spawnSync` waits for holds the limit up,
// so each of those has a limit of its own.
export function stopAfter(stop, most, onLimit) {
  const limit = new AbortController();
  const timer = setTimeout(() => {
    if (!stop.aborted) {
      try {
        onLimit();
      } finally {
        limit.abort(`the limit of ${most / 60_000} min`);
      }
    }
  }, most);
  // It mustn't keep the test from ending.
  timer.unref();
  return AbortSignal.any([stop, limit.signal]);
}

// The numbers of the processes whose program is in one of the folders. `list` has one line
// for each process, with its number and the path of its program.
export function findProcesses(list, folders, platform) {
  const { sep } = platform === "win32" ? win32 : posix;
  const plain = (path) => (platform === "win32" ? path.toLowerCase() : path);
  const starts = folders.map((folder) => plain(`${folder}${sep}`));
  return list
    .split("\n")
    .map((line) => /^\s*(\d+)\s+(\S.*?)\s*$/.exec(line))
    .filter((match) => match !== null && starts.some((start) => plain(match[2]).startsWith(start)))
    .map((match) => Number(match[1]));
}

// On Linux, the app starts no other, so `end` finds everything.
function ownProcesses(platform) {
  return platform.listProcesses === undefined
    ? []
    : findProcesses(platform.listProcesses(), platform.folders, process.platform);
}

// Ends the app that this script started, if there is one, and everything else that runs
// from the folders of the test. The app that an update starts isn't a child of this
// script. Throws if something is left.
async function endAll(platform, app) {
  const isEnded = app === null || (await end(app, TIMES.end));
  let pids = ownProcesses(platform);
  for (const signal of ["SIGTERM", "SIGKILL"]) {
    for (const pid of pids) {
      try {
        process.kill(pid, signal);
      } catch {
        // Perhaps it has just ended by itself. What is left is looked at below.
      }
    }
    await waitFor(() => {
      pids = ownProcesses(platform);
      return pids.length === 0;
    }, TIMES.end);
  }
  if (!isEnded || pids.length > 0) {
    throw new Error("the app or a program that it started can't be ended");
  }
}

// Tries again for a while.
async function remove(path) {
  let reason;
  const isGone = await waitFor(() => {
    try {
      rmSync(path, { recursive: true, force: true });
      return true;
    } catch (error) {
      reason = error;
      return false;
    }
  }, TIMES.remove);
  if (!isGone) {
    throw reason;
  }
}

// The platforms
//
// Each one has:
// - `kind`, `bundles`, `configs`: the file of the release, and how to build it
// - `cases`
// - `executable` and `env`, to start the installed app
// - `check`: throws if the test can't or mustn't run here
// - `pack`: takes the package that was just built into a folder, and returns the path of
//   the update file
// - `install`: replaces what is installed by a fresh 0.1.0
// - `readVersion`: of the installed app, or null
// - `folders` and `listProcesses`: see `findProcesses`
// - `finish`: removes what isn't in the temporary folder

function linux({ root, home }) {
  const folder = join(root, "app");
  return {
    kind: "deb",
    bundles: "deb",
    configs: [],
    cases: NOTICE_CASES,
    executable: join(folder, "usr", "bin", PROGRAM),
    env: { ...process.env, ...xdgFolders(home), ...deadBus(home) },
    check() {
      if (process.arch !== "x64") {
        throw new Error("the package for Linux is made on x86-64 only");
      }
      if (!process.env.DISPLAY && !process.env.WAYLAND_DISPLAY) {
        throw new Error("there is no screen; start this with xvfb-run");
      }
    },
    pack(version, dir) {
      const name = releaseFiles(version).deb;
      const file = join(dir, name);
      copyFileSync(join(BUNDLES, "deb", name), file);
      const problems = cleanDeb(file);
      if (problems.length > 0) {
        throw new Error(problems.join("; "));
      }
      return file;
    },
    async install() {
      await remove(folder);
      read("dpkg-deb", ["--extract", join(root, OLD, releaseFiles(OLD).deb), folder]);
    },
    readVersion: () => null,
    async finish() {},
  };
}

function macos({ root, home, temp, stop }) {
  const bundle = join(root, "app", "signxline.app");
  const copy = (from, to) => read("/usr/bin/ditto", [from, to]);
  return {
    kind: "app",
    // Only for the processor of this computer, which takes half the time. The job that
    // makes the packages builds for both.
    bundles: "app",
    configs: ["tauri.ad-hoc.conf.json"],
    cases: CASES,
    executable: join(bundle, "Contents", "MacOS", PROGRAM),
    // The updater's own temporary folders.
    env: { ...process.env, TMPDIR: temp },
    check() {},
    async pack(version, dir) {
      const app = join(dir, "signxline.app");
      copy(join(BUNDLES, "macos", "signxline.app"), app);
      const file = join(dir, releaseFiles(version).app);
      const script = join(DESKTOP, "release", "pack-macos.sh");
      await run("pack-macos.sh", "/bin/bash", [script, app, file], { stop });
      return file;
    },
    async install() {
      await remove(bundle);
      copy(join(root, OLD, "signxline.app"), bundle);
    },
    readVersion: () => plistVersion(readFileSync(join(bundle, "Contents", "Info.plist"), "utf8")),
    // macOS can leave out the start of a path like /private/var.
    folders: [root, root.replace(/^\/private(?=\/)/, "")],
    // One option for each column, because the text after a "=" goes to the end.
    listProcesses: () => read("/bin/ps", ["-axww", "-o", "pid=", "-o", "comm="]),
    async finish() {},
  };
}

// What the installer writes for the current user: the installed app, and the folder for
// the next installation. The second stays when the app is uninstalled.
const REGISTRY = {
  installed: String.raw`HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\signxline`,
  publisher: String.raw`HKCU:\Software\signxline`,
  product: String.raw`HKCU:\Software\signxline\signxline`,
};

const READ_REGISTRY = [
  `$isInstalled = Test-Path -LiteralPath '${REGISTRY.installed}'`,
  `$hasKey = Test-Path -LiteralPath '${REGISTRY.product}'`,
  "$folder = $null",
  `if ($hasKey) { $folder = (Get-Item -LiteralPath '${REGISTRY.product}').GetValue('') }`,
  "@{ isInstalled = $isInstalled; hasKey = $hasKey; folder = $folder } | ConvertTo-Json -Compress",
].join("; ");

const CLEAN_REGISTRY =
  `if (Test-Path -LiteralPath '${REGISTRY.product}') {` +
  ` Remove-Item -LiteralPath '${REGISTRY.product}' -Recurse;` +
  ` $rest = Get-Item -LiteralPath '${REGISTRY.publisher}';` +
  " if ($rest.SubKeyCount -eq 0 -and $rest.ValueCount -eq 0) {" +
  ` Remove-Item -LiteralPath '${REGISTRY.publisher}' } }`;

// Throws if there is anything in the place of the installation. The test would replace
// and then remove it.
export function checkNoInstallation(folder) {
  // Also finds a link that leads nowhere.
  if (lstatSync(folder, { throwIfNoEntry: false }) !== undefined) {
    throw new Error(`${folder} is already there, and this test would replace and remove it`);
  }
}

// Throws if the app is installed in another folder, or if the installer would choose
// another one, because the app was there before.
export function checkRegistry({ isInstalled, folder: previous }, folder) {
  if (isInstalled) {
    throw new Error("signxline is installed, and this test would replace and remove it");
  }
  const plain = (path) => win32.resolve(path).toLowerCase();
  if (previous && plain(previous) !== plain(folder)) {
    throw new Error(`the installer would use ${previous}, and this test needs ${folder}`);
  }
}

function windows({ root, temp }) {
  const local = process.env.LOCALAPPDATA;
  const folder = join(local ?? root, "signxline");
  const executable = join(folder, `${PROGRAM}.exe`);
  // For the installer and the uninstaller too, which leave files there.
  const env = { ...process.env, TEMP: temp, TMP: temp };
  // Whether what is in the folder comes from this run, whether this run has installed
  // anything, and whether the registry had the product's key before it.
  let isOurs = false;
  let hasInstalled = false;
  let hadKey = true;
  const platform = {
    kind: "exe",
    bundles: "nsis",
    configs: [],
    cases: CASES,
    executable,
    env,
    // Someone can install signxline while the test builds. That one must not be ended.
    get folders() {
      return isOurs ? [folder, root] : [root];
    },
    listProcesses: () =>
      powershell(
        "Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath } |" +
          " ForEach-Object { '{0} {1}' -f $_.ProcessId, $_.ExecutablePath }",
        {},
        // Asked several times while the test ends, which mustn't take until the job's limit.
        { timeout: TIMES.list },
      ),
  };
  const readRegistry = () => {
    const registry = JSON.parse(powershell(READ_REGISTRY));
    checkRegistry(registry, folder);
    return registry;
  };

  const uninstall = async () => {
    if (!isOurs) {
      return;
    }
    if (existsSync(folder)) {
      // It starts a copy of itself and ends. The copy does the work.
      await run("the uninstaller", join(folder, "uninstall.exe"), ["/S"], { env });
      if (!(await waitFor(() => !existsSync(folder), TIMES.uninstall))) {
        throw new Error(`${folder} is still there after the uninstaller`);
      }
    }
    // It goes on with the registry, and would remove what the next installation writes.
    if (!(await waitFor(() => ownProcesses(platform).length === 0, TIMES.uninstall))) {
      throw new Error("the uninstaller doesn't end");
    }
    isOurs = false;
  };

  return Object.assign(platform, {
    check() {
      if (process.arch !== "x64") {
        throw new Error("the installer for Windows is made on x86-64 only");
      }
      if (!local) {
        throw new Error("LOCALAPPDATA is not set");
      }
      checkNoInstallation(folder);
      hadKey = readRegistry().hasKey;
    },
    pack(version, dir) {
      const name = releaseFiles(version).exe;
      const file = join(dir, name);
      copyFileSync(join(BUNDLES, "nsis", name), file);
      return file;
    },
    async install() {
      await uninstall();
      // The build takes long enough for someone to install the app meanwhile.
      checkNoInstallation(folder);
      readRegistry();
      isOurs = true;
      hasInstalled = true;
      // Without `stop`: a half installation has no uninstaller.
      await run("the installer", join(root, OLD, releaseFiles(OLD).exe), ["/S"], { env });
    },
    readVersion: () =>
      plainVersion(
        powershell("(Get-Item -LiteralPath $env:UPDATE_TEST_FILE).VersionInfo.ProductVersion", {
          UPDATE_TEST_FILE: executable,
        }),
      ),
    async finish() {
      await uninstall();
      if (hasInstalled && !hadKey) {
        powershell(CLEAN_REGISTRY);
      }
    },
  });
}

const PLATFORMS = { linux, darwin: macos, win32: windows };

// Building

// What is missing for the builds, which take long.
function checkNeeds() {
  const problems = [];
  if (!existsSync(TAURI)) {
    problems.push("the npm packages are missing: run `npm ci --ignore-scripts` in apps/desktop");
  }
  attempt(problems, PACKAGE_CONFIG, () => {
    const { bundle } = JSON.parse(decodeUtf8(readFileSync(join(SOURCE, PACKAGE_CONFIG))));
    for (const path of Object.keys(bundle.resources)) {
      if (!existsSync(join(SOURCE, path))) {
        problems.push(`src-tauri/${path} is missing: release/notices.mjs makes it`);
      }
    }
  });
  // It reads the files of all crates. Its output isn't needed.
  const args = ["metadata", "--format-version", "1", "--locked", "--offline"];
  const options = { cwd: SOURCE, stdio: "ignore", timeout: TIMES.program };
  const { error, status } = spawnSync("cargo", args, options);
  if (error !== undefined) {
    problems.push(`cargo can't be started: ${error.message}`);
  } else if (status !== 0) {
    problems.push("crates are missing: run `cargo fetch --locked` in apps/desktop/src-tauri");
  }
  return problems;
}

// The part of the configuration that is known only now. `data` is the folder for the
// settings, the log in `logs`, and, except on macOS, the data of the web view.
export function testConfig({ version, publicKey, base, data }) {
  return {
    version,
    app: { appDirectoriesOverride: data },
    plugins: { updater: { pubkey: publicKey, endpoints: [`${base}/latest.json`] } },
  };
}

// Returns the path of the update file.
async function build(version, { platform, root, publicKey, base, data, stop }) {
  const own = join(root, `config-${version}.json`);
  writeFileSync(own, JSON.stringify(testConfig({ version, publicKey, base, data })));
  const names = [PACKAGE_CONFIG, ...platform.configs, "tauri.update-test.conf.json"];
  const configs = [...names.map((name) => join(SOURCE, name)), own];

  // A developer's own keys and certificates must not be used.
  const env = Object.entries(process.env).filter(([name]) => !/^(TAURI|APPLE)_/i.test(name));
  // So that no package of an earlier build can be taken for this one.
  rmSync(BUNDLES, { recursive: true, force: true });
  const args = ["build", "--features", "update-test", "--bundles", platform.bundles];
  await run(
    `the build of ${version}`,
    process.execPath,
    [TAURI, ...args, ...configs.flatMap((config) => ["--config", config])],
    {
      cwd: DESKTOP,
      env: { ...Object.fromEntries(env), CARGO_TARGET_DIR: TARGET },
      most: TIMES.build,
      stop,
    },
  );

  const dir = join(root, version);
  mkdirSync(dir);
  return platform.pack(version, dir);
}

// Builds both versions and signs them. Returns the offers, which have been checked.
async function prepare({ platform, root, data, server, stop }) {
  announce("making the keys for the updates");
  const signer = makeSigner();
  const publicKey = signer.newKey("test");
  const otherKey = signer.newKey("other");

  // One after the other, because they share the target folder.
  const files = {};
  for (const version of [OLD, NEW]) {
    const options = { platform, root, publicKey, base: server.base, data, stop };
    files[version] = await build(version, options);
  }

  announce("signing the updates");
  const sign = (key, version, signedFor) => {
    signer.sign(key, files[version], signedFor);
    const path = `${files[version]}.sig`;
    const text = readFileSync(path, "utf8");
    rmSync(path);
    return text;
  };
  const offers = makeOffers({
    kind: platform.kind,
    base: server.base,
    data: { [OLD]: readFileSync(files[OLD]), [NEW]: readFileSync(files[NEW]) },
    signatures: {
      good: sign("test", NEW, NEW),
      old: sign("test", OLD, OLD),
      "no version": sign("test", NEW, null),
      "other key": sign("other", NEW, NEW),
    },
  });
  const problems = checkOffers(offers, { publicKey, otherKey });
  if (problems.length > 0) {
    throw new Error(problems.join("; "));
  }
  return offers;
}

// Running the cases

function readInstalled(platform) {
  const hash = createHash("sha256").update(readFileSync(platform.executable)).digest("hex");
  return { version: platform.readVersion(), hash };
}

// Waits for the end of the update, whatever it is. Returns the problems that aren't in
// the log.
async function watchUpdate({ app, readLog, expected, stop }) {
  const isOver = await waitFor(
    () => stop.aborted || isUpdateOver(readLog(), expected),
    TIMES.update,
  );
  await waitFor(() => stop.aborted, TIMES.after);
  const problems = isOver ? [] : [`the update isn't over after ${TIMES.update / 1000} s`];
  // After a stop, nobody has waited for its end. A stop is noticed up to 0.1 s late, so an
  // app that ended in that time is reported too.
  if (expected.installs && app.ended === null && !stop.aborted) {
    problems.push("the old app still runs");
  }
  if (expected.installs && app.ended !== null && app.ended !== "exit code 0") {
    problems.push(`the old app ended with ${app.ended}`);
  }
  if (!expected.installs && app.ended !== null) {
    problems.push(`the app ended by itself, with ${app.ended}`);
  }
  return problems;
}

// Returns the problems, the app's log and the requests that came to the server.
export async function runCase({ platform, offers, home, temp, data, server, stop }, expected) {
  const offer = offers[expected.offer];
  const { executable, env } = platform;
  const logs = join(data, "logs");
  const readLog = () => {
    const path = join(logs, LOG);
    return existsSync(path) ? readFileSync(path, "utf8") : "";
  };
  const problems = [];
  let wasStarted = false;
  let app = null;
  try {
    announce(`the case with the offer: ${expected.offer}`);
    await remove(home);
    mkdirSync(temp, { recursive: true });
    await platform.install();
    const before = readInstalled(platform);
    if (before.version !== null && before.version !== OLD) {
      throw new Error(`the fresh installation is version ${before.version}`);
    }
    // The release workflow looks for it in the same way and must not find it. If the search
    // didn't work, every build would look like a good release.
    if (!hasMarker(executable)) {
      throw new Error("find-marker.mjs doesn't find the marker in this build");
    }

    const early = server.serve(filesOf(offer));
    problems.push(...early.map((request) => `request before the start: ${request}`));
    announce("the app, and its update");
    app = await launch(executable, [], { env });
    wasStarted = true;
    problems.push(...(await watchUpdate({ app, readLog, expected, stop })));
    await endAll(platform, app);
    app = null;

    // A good update has already started the app again.
    if (!expected.installs && !stop.aborted) {
      announce("the second start");
      const second = await startTest({ executable, logs, env, stop });
      problems.push(...second.map((problem) => `second start: ${problem}`));
    }
    // A stop can come before the new version is there, or while it is written.
    if (!stop.aborted) {
      problems.push(...judgeInstalled(before, readInstalled(platform), expected));
    }
  } catch (error) {
    problems.push(error.message);
  }
  try {
    await endAll(platform, app);
  } catch (error) {
    problems.push(error.message);
  }

  const requests = server.serve({});
  const log = attempt(problems, LOG, readLog) ?? "";
  // After a stop, what is missing there says nothing about the app.
  if (wasStarted && !stop.aborted) {
    const paths = ["/latest.json", ...(expected.downloads ? [offer.path] : [])];
    problems.push(...judgeLog(log, expected), ...judgeRequests(requests, paths));
  }
  // The others can say what hung, or come from the stop itself.
  return { problems: stop.aborted ? ["stopped", ...problems] : problems, log, requests };
}

// Runs all cases, also after one that failed. Returns the names of those that did.
async function runCases(test) {
  const failed = [];
  for (const [name, expected] of Object.entries(test.platform.cases)) {
    if (test.stop.aborted) {
      break;
    }
    const { problems, log, requests } = await runCase(test, expected);
    console.log(`${name}: ${problems.length === 0 ? "ok" : "failed"}`);
    if (problems.length === 0) {
      continue;
    }
    failed.push(name);
    // In CI, this is all that anyone sees.
    const lines = log.split("\n").filter((line) => line !== "");
    report([
      ...problems.map((problem) => `${name}: ${problem}`),
      `${name}: the app's log has ${lines.length} lines`,
      ...lines.map((line) => `  ${line}`),
      `${name}: the server got ${requests.length} requests`,
      ...requests.map((request) => `  ${request}`),
    ]);
  }
  return failed;
}

async function main(args) {
  if (args.length !== 0) {
    console.error("usage: node release/update-test.mjs");
    return 1;
  }
  const makePlatform = PLATFORMS[process.platform];
  if (makePlatform === undefined) {
    return report([`the app isn't made for ${process.platform}`]);
  }
  let stop = stopOnSignals();
  let isCleaning = false;
  if (process.env.GITHUB_ACTIONS === "true") {
    const describe = (title) => {
      announce(title);
      describeMachine().forEach((line) => console.error(`  ${oneLine(line)}`));
    };
    // To compare with, and to see that this works before it is needed.
    describe("the computer at the start");
    stop = stopAfter(stop, TIMES.all, () => {
      if (!isCleaning) {
        describe("this takes too long. The computer now");
      }
    });
  }
  const problems = [];
  const root = attempt(problems, "temporary folder", () =>
    // Its real path: macOS doesn't restart an app through a link, and Windows can have a
    // short form that the list of the processes doesn't have.
    realpathSync.native(mkdtempSync(join(resolve(tmpdir()), "update-test-"))),
  );
  if (root === undefined) {
    return report(problems);
  }

  // Emptied before each case. `data` is in the built apps, so it is always the same.
  const home = join(root, "home");
  const folders = { root, home, temp: join(home, "temp"), data: join(home, "data") };
  const platform = makePlatform({ ...folders, stop });
  let server = null;
  try {
    attempt(problems, "this computer", () => platform.check());
    announce("looking for what the builds need");
    problems.push(...checkNeeds());
    if (problems.length === 0) {
      // Until the end, because its port is in the built apps.
      server = await startServer();
      const offers = await prepare({ ...folders, platform, server, stop });
      const failed = await runCases({ ...folders, platform, server, stop, offers });
      if (failed.length > 0) {
        problems.push(`failed: ${failed.join(", ")}`);
      }
    }
  } catch (error) {
    problems.push(error.message);
  }
  if (stop.aborted) {
    problems.push(`stopped by ${stop.reason}`);
  }

  // Each of them also if another one fails.
  isCleaning = true;
  announce("cleaning up");
  const isKept = process.env.UPDATE_TEST_KEEP === "1";
  for (const step of [
    () => platform.finish(),
    () => server?.close(),
    // They have the names of a release.
    () => remove(BUNDLES),
    () => (isKept ? console.error(`kept: ${oneLine(root)}`) : remove(root)),
  ]) {
    try {
      await step();
    } catch (error) {
      problems.push(`cleaning up: ${error.message}`);
    }
  }
  return report(problems);
}

if (isMain(import.meta.url)) {
  process.exitCode = await main(process.argv.slice(2));
}
